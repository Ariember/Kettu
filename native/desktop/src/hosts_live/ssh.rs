//! SSH computers use OpenSSH unless explicitly bound to a trusted server.
pub(super) mod address;
mod form;
mod view;

use std::collections::{HashMap, HashSet, VecDeque};

use gpui::{Context, Entity, Subscription, Window};
use gpui_component::input::InputState;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    AddMode, HostItem, PairingMode, PairingPhase, PendingKind, PendingRemove, Snapshot,
    ValidatedSsh, validate_ssh_draft, wsl::WslStartupMode as Startup,
};
use crate::{Workbench, settings::SubPage, ui::Theme};

#[derive(Default, Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct HostFields {
    ssh_startup: Option<Startup>,
    ssh_idle_timeout_minutes: Option<u16>,
    ssh_has_identity_file: bool,
    ssh_server_id: Option<String>,
    ssh_paused: Option<String>,
    ssh_failure: Option<Failure>,
    retrying: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
struct Failure {
    problem: String,
    detail: Option<String>,
}

impl Failure {
    fn label(&self, t: Theme) -> String {
        let key = match self.problem.as_str() {
            "missing" => "hosts.state.ssh.missing",
            "unreachable" => "hosts.state.ssh.unreachable",
            "auth" => "hosts.state.ssh.auth",
            "host_unknown" => "hosts.state.ssh.host_unknown",
            "host_changed" => "hosts.state.ssh.host_changed",
            "forwarding" => "hosts.state.ssh.forwarding",
            "refused" => "hosts.state.ssh.refused",
            "failed"
                if let Some(line) = self
                    .detail
                    .as_deref()
                    .and_then(|s| s.lines().map(str::trim).find(|s| !s.is_empty())) =>
            {
                return t
                    .setting("hosts.state.ssh.failedDetail")
                    .replace("{{detail}}", &line.chars().take(120).collect::<String>());
            }
            _ => "hosts.state.ssh.failed",
        };
        t.setting(key).to_owned()
    }
}

impl HostFields {
    fn idle_timeout(&self) -> Option<u16> {
        let mode = self.ssh_startup?;
        if mode == Startup::OnLaunch {
            return None;
        }
        Some(
            self.ssh_idle_timeout_minutes
                .filter(|n| *n <= 1440)
                .unwrap_or(if mode == Startup::OnDemand { 10 } else { 0 }),
        )
    }

    fn standby(&self) -> bool {
        self.ssh_paused.as_deref() == Some("idle")
    }

    pub(super) fn offline_text(&self, t: Theme) -> Option<String> {
        if self.standby() {
            Some(t.setting("hosts.state.ssh.idle").to_owned())
        } else if self.retrying {
            Some(t.setting("hosts.state.connecting").to_owned())
        } else {
            self.ssh_failure.as_ref().map(|failure| failure.label(t))
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Alias {
    alias: String,
    user: Option<String>,
    hostname: String,
    port: u16,
    proxy_jump: Option<String>,
    host_id: Option<String>,
}

impl Alias {
    fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || [&self.alias, &self.hostname]
                .into_iter()
                .map(String::as_str)
                .chain(self.user.as_deref())
                .chain(self.proxy_jump.as_deref())
                .any(|s| s.to_lowercase().contains(query))
    }
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
enum Config {
    Ok {
        hosts: Vec<Alias>,
    },
    Failed {
        reason: String,
        path: Option<String>,
        detail: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "action")]
enum ConfigReply {
    #[serde(rename = "sshConfig")]
    Config { config: Config },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Address,
    Startup,
    Idle,
    Uninstall,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Address => "changeSsh",
            Self::Startup | Self::Idle => "setSshPolicy",
            Self::Uninstall => "uninstallSsh",
        }
    }
}

struct Pending {
    token: u32,
    host_id: String,
    action: Action,
    target: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManageReply {
    action: String,
    host_id: String,
    ok: bool,
    reason: Option<String>,
    detail: Option<String>,
}

struct ManageError {
    request: Pending,
    reason: String,
    detail: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Work {
    sessions: usize,
    terminals: usize,
    background: usize,
    systemd_cgroup_kill: bool,
}

#[derive(Default)]
pub(super) struct State {
    config: Option<Config>,
    loading: Option<u32>,
    filter: Option<Entity<InputState>>,
    filter_sub: Option<Subscription>,
    selected: HashSet<String>,
    manual: bool,
    pub(super) editing: Option<String>,
    pub(super) key_file: bool,
    picker_epoch: u64,
    pending: Option<Pending>,
    binding: Option<view::binding::Choice>,
    error: Option<ManageError>,
    pub(super) uninstall: bool,
    delete_data: bool,
    pending_work: Option<(u32, String)>,
    work: Option<Work>,
    queue: VecDeque<String>,
    current: Option<String>,
    failures: HashMap<String, String>,
}

impl State {
    pub(super) fn config_loaded(&self) -> bool {
        self.config.is_some() || self.loading.is_some()
    }
    pub(super) fn filter_composing(&self, cx: &Context<Workbench>) -> bool {
        self.filter
            .as_ref()
            .is_some_and(|f| f.read(cx).is_composing())
    }
    pub(super) fn is_managing(&self) -> bool {
        self.pending.is_some()
    }
    pub(super) fn saving_address(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.action == Action::Address)
    }
    pub(super) fn reset_remove(&mut self) {
        self.uninstall = false;
        self.delete_data = false;
        self.pending_work = None;
        self.work = None;
    }
    pub(super) fn checking_work(&self) -> bool {
        self.uninstall && self.pending_work.is_some()
    }
    pub(super) fn clear_batch(&mut self) {
        self.queue.clear();
        self.current = None;
    }
    pub(super) fn begin_batch(&mut self, target: &str) {
        if !self.queue.is_empty() {
            self.current = Some(target.to_owned());
        }
    }
    pub(super) fn confirm_targets(&self, target: &str) -> String {
        std::iter::once(target)
            .chain(self.queue.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(", ")
    }
    pub(super) fn sync_snapshot(&mut self, snapshot: &Snapshot) {
        if let Some(Config::Ok { hosts }) = &mut self.config {
            for alias in hosts {
                if alias
                    .host_id
                    .as_deref()
                    .is_some_and(|id| snapshot.host(id).is_none())
                {
                    alias.host_id = None;
                }
                if let Some(host) = snapshot.hosts.iter().find(|h| {
                    h.is_ssh
                        && !h.is_removed()
                        && h.ssh_target.as_deref() == Some(alias.alias.as_str())
                }) {
                    alias.host_id = Some(host.id.clone());
                    self.selected.remove(&alias.alias);
                }
            }
        }
    }
}

impl Workbench {
    fn check_ssh_running_work(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = &self.live_hosts.confirm_remove else {
            return;
        };
        if !self.live_hosts.ssh.uninstall || self.known_ssh_host(&confirm.host_id).is_none() {
            return;
        }
        let id = confirm.host_id.clone();
        self.live_hosts.ssh.work = None;
        self.live_hosts.ssh.pending_work = self
            .send_service(
                "hosts",
                0,
                json!({"action":"sshRunningWork","hostId":id}),
                cx,
            )
            .map(|token| (token, id));
        cx.notify();
    }

    fn known_ssh_host(&self, id: &str) -> Option<&HostItem> {
        self.live_hosts
            .snapshot
            .as_ref()?
            .host(id)
            .filter(|h| h.is_ssh && !h.is_removed())
    }

    fn manage_ssh_host(
        &mut self,
        id: String,
        action: Action,
        mut payload: Value,
        cx: &mut Context<Self>,
    ) {
        if self.live_hosts.is_busy() || self.is_remote_workspace() {
            return;
        }
        if self.known_ssh_host(&id).is_none() {
            self.live_hosts.record_error("conflict".into());
            cx.notify();
            return;
        }
        payload["action"] = json!(action.name());
        payload["hostId"] = json!(id);
        self.live_hosts.ssh.error = None;
        self.live_hosts.last_error = None;
        self.live_hosts.last_notice = None;
        let target = payload["target"].as_str().unwrap_or_default().to_owned();
        if let Some(token) = self.send_service("hosts", 0, payload, cx) {
            self.live_hosts.ssh.pending = Some(Pending {
                token,
                host_id: id,
                action,
                target,
            });
        } else {
            self.live_hosts.record_error("request_failed".into());
        }
        cx.notify();
    }

    pub(super) fn change_host_ssh_address(&mut self, draft: ValidatedSsh, cx: &mut Context<Self>) {
        let Some(id) = self.live_hosts.ssh.editing.clone() else {
            return;
        };
        self.manage_ssh_host(id, Action::Address, Value::Object(draft.address()), cx);
    }

    pub(super) fn uninstall_ssh_host(&mut self, confirm: PendingRemove, cx: &mut Context<Self>) {
        let payload = json!({"confirmed": true, "data": self.live_hosts.ssh.delete_data});
        self.live_hosts.ssh.reset_remove();
        self.manage_ssh_host(confirm.host_id, Action::Uninstall, payload, cx);
    }

    pub(super) fn receive_host_ssh(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some((_, id)) = self
            .live_hosts
            .ssh
            .pending_work
            .take_if(|(pending, _)| *pending == token)
        {
            if self
                .live_hosts
                .confirm_remove
                .as_ref()
                .is_some_and(|c| c.host_id == id)
            {
                self.live_hosts.ssh.work = result
                    .as_ref()
                    .ok()
                    .filter(|v| {
                        v["action"] == "sshRunningWork" && v["hostId"].as_str() == Some(id.as_str())
                    })
                    .and_then(|v| Work::deserialize(&v["work"]).ok());
            }
            cx.notify();
            return true;
        }
        if self.live_hosts.ssh.loading == Some(token) {
            let ssh = &mut self.live_hosts.ssh;
            ssh.loading = None;
            let config = match result
                .as_ref()
                .ok()
                .and_then(|v| ConfigReply::deserialize(v).ok())
            {
                Some(ConfigReply::Config { config }) => config,
                None => Config::Failed {
                    reason: "request_failed".into(),
                    path: None,
                    detail: None,
                },
            };
            if let Config::Ok { hosts } = &config {
                ssh.selected.retain(|name| {
                    hosts
                        .iter()
                        .any(|h| h.host_id.is_none() && &h.alias == name)
                });
            } else {
                ssh.selected.clear();
            }
            ssh.config = Some(config);
            if let Some(snapshot) = &self.live_hosts.snapshot {
                ssh.sync_snapshot(snapshot);
            }
            cx.notify();
            return true;
        }
        let Some(request) = self.live_hosts.ssh.pending.take_if(|p| p.token == token) else {
            return false;
        };
        let reply = result
            .as_ref()
            .ok()
            .and_then(|v| ManageReply::deserialize(v).ok())
            .filter(|r| r.action == request.action.name() && r.host_id == request.host_id);
        if reply.as_ref().is_some_and(|r| r.ok) {
            if request.action == Action::Address
                && self.live_hosts.ssh.editing.as_ref() == Some(&request.host_id)
                && self.live_hosts.add_open
            {
                self.toggle_live_hosts_add(window, cx);
            }
            if request.action == Action::Uninstall
                && matches!(&self.settings.subpage, Some(SubPage::HostDetail(id)) if id == &request.host_id)
            {
                self.settings.subpage = None;
            }
            self.refresh_live_hosts(cx);
        } else {
            let reason = reply
                .as_ref()
                .and_then(|r| r.reason.clone())
                .or_else(|| result.as_ref().err().cloned())
                .unwrap_or_else(|| "request_failed".into());
            self.live_hosts.ssh.error = Some(ManageError {
                request,
                reason,
                detail: reply.and_then(|r| r.detail),
            });
        }
        cx.notify();
        true
    }
}
