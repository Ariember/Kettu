//! Updates on a paired computer are addressed by host and connection generation.
//! Requests never depend on the active thread or install a remote settings snapshot.
use crate::{
    Workbench,
    actions::Overlay,
    hosts_live::HostConnState,
    settings::{
        SectionId,
        controls::{card, group_head, row_label, secondary_btn},
    },
    ui::{Theme, col, row},
};
use gpui::{Context, Div, PromptButton, PromptLevel, Window, prelude::*, px};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppStatus {
    phase: String,
    current: Option<String>,
    target: Option<String>,
    progress: Option<u8>,
    checked: bool,
    can_check: bool,
    can_download: bool,
    can_restart: bool,
    can_cancel: bool,
    can_wait: bool,
    can_now: bool,
    sessions: usize,
    terminals: usize,
    unsaved: usize,
    systemd: bool,
}

impl AppStatus {
    fn description(&self, t: Theme) -> String {
        let label = match self.phase.as_str() {
            "off" => t.setting("about.updates.none"),
            "idle" if !self.checked => t.setting("about.updates.notChecked"),
            "idle" => t.tr("Up to date", "已是最新版本"),
            "checking" => t.setting("about.updates.checking"),
            "available" if self.can_download => t.tr("Update available", "有可用更新"),
            "available" => t.tr("Update on this computer", "请在该电脑上更新"),
            "downloading" => t.tr("Downloading", "正在下载"),
            "moving" => t.tr("Moving the app", "正在移动应用"),
            "ready" => t.tr("Ready to restart", "可以重启更新"),
            "waiting_for_idle" => t.tr("Waiting for work to finish", "等待工作结束"),
            "awaiting_confirmation" => t.tr("Confirm when to update", "请选择更新时间"),
            "awaiting_host_confirmation" => {
                t.tr("Confirm on the paired computer", "请在已配对的电脑上确认")
            }
            "restarting" => t.tr("Restarting…", "正在重启…"),
            "cancelled" => t.tr("Cancelled", "已取消"),
            _ => t.setting("about.updates.failed"),
        };
        let mut text = label.to_owned();
        if let Some(current) = &self.current {
            text.push_str(&format!(" · v{current}"));
        }
        if let Some(target) = &self.target {
            text.push_str(&format!(" → v{target}"));
        }
        if let Some(progress) = self.progress {
            text.push_str(&format!(" · {progress}%"));
        }
        if self.can_now || self.can_wait {
            text.push_str(&if t.zh {
                format!(
                    " · {} 个会话，{} 个终端，{} 个未保存文件",
                    self.sessions, self.terminals, self.unsaved
                )
            } else {
                format!(
                    " · {} sessions, {} terminals, {} unsaved files",
                    self.sessions, self.terminals, self.unsaved
                )
            });
        }
        if self.systemd {
            text.push_str(t.tr(
                " · Restarting stops background processes",
                " · 重启将停止后台进程",
            ));
        }
        text
    }
    fn polling(&self) -> bool {
        matches!(
            self.phase.as_str(),
            "checking"
                | "moving"
                | "downloading"
                | "restarting"
                | "waiting_for_idle"
                | "awaiting_host_confirmation"
        )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Harness {
    id: String,
    current: Option<String>,
    target: Option<String>,
    source: String,
    can_update: bool,
    can_skip: bool,
    busy: bool,
    failed: bool,
    skipped: bool,
    downgrade: bool,
}

impl Harness {
    fn description(&self, t: Theme) -> String {
        let status = if self.busy {
            t.tr("Updating…", "正在更新…")
        } else if self.failed {
            t.setting("about.updates.failed")
        } else if self.skipped {
            t.tr("Skipped", "已跳过")
        } else if self.downgrade {
            t.tr("Downgrade", "回退版本")
        } else if self.can_update {
            t.tr("Update available", "有可用更新")
        } else {
            t.tr("Manage on the paired computer", "请在已配对的电脑上管理")
        };
        let current = self.current.as_deref().unwrap_or("—");
        let target = self.target.as_deref().unwrap_or("—");
        format!("{status} · {current} → {target} · {}", self.source)
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum AutoUpdate {
    Waiting,
    Updating,
    Failed,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    auto_update: Option<AutoUpdate>,
    host_id: String,
    generation: u64,
    revision: u64,
    app: Option<AppStatus>,
    harnesses: Option<Vec<Harness>>,
}

impl Snapshot {
    fn accept(data: &Value, host: &str) -> Option<Self> {
        serde_json::from_value::<Self>(data.clone())
            .ok()
            .filter(|s| s.host_id == host && s.generation > 0 && s.revision > 0)
    }
    fn polling(&self) -> bool {
        matches!(
            self.auto_update,
            Some(AutoUpdate::Waiting | AutoUpdate::Updating)
        ) || self.app.as_ref().is_some_and(AppStatus::polling)
            || self.harnesses.iter().flatten().any(|h| h.busy)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Command {
    Status,
    Check,
    CheckHarnesses,
    Download,
    Restart,
    Now,
    WhenIdle,
    Cancel,
    Update(usize),
    Skip(usize),
    Stop(usize),
}
impl Command {
    fn name(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Check => "check",
            Self::CheckHarnesses => "checkHarnesses",
            Self::Download => "download",
            Self::Restart => "restart",
            Self::Now => "now",
            Self::WhenIdle => "whenIdle",
            Self::Cancel => "cancel",
            Self::Update(_) => "harnessUpdate",
            Self::Skip(_) => "harnessSkip",
            Self::Stop(_) => "harnessCancel",
        }
    }
    fn index(self) -> Option<usize> {
        match self {
            Self::Update(i) | Self::Skip(i) | Self::Stop(i) => Some(i),
            _ => None,
        }
    }
    fn changes(self) -> bool {
        !matches!(self, Self::Status | Self::Check | Self::CheckHarnesses)
    }
    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Status => t.tr("Refresh", "刷新"),
            Self::Check => t.setting("about.updates.check"),
            Self::CheckHarnesses => t.tr("Check harnesses", "检查 Harness 更新"),
            Self::Download => t.tr("Download", "下载"),
            Self::Restart => t.tr("Restart and update", "重启更新"),
            Self::Now => t.tr("Update now", "立即更新"),
            Self::WhenIdle => t.tr("When idle", "空闲时更新"),
            Self::Cancel | Self::Stop(_) => t.tr("Cancel update", "取消更新"),
            Self::Update(_) => t.setting("about.updates.update"),
            Self::Skip(_) => t.tr("Skip this version", "跳过此版本"),
        }
    }
}

#[derive(Default)]
struct Host {
    snapshot: Option<Snapshot>,
    pending: Option<(u32, Command)>,
    check_after_status: bool,
    failed: bool,
    epoch: usize,
}
#[derive(Default)]
pub(crate) struct State {
    hosts: HashMap<String, Host>,
}
impl State {
    // The compact About summary must use the same actionable plans as Updates.
    // Stale replies from a previous connection cannot contribute to the totals.
    pub(crate) fn counts(&self, hosts: Option<&crate::hosts_live::Snapshot>) -> (usize, usize) {
        let mut available = 0;
        let mut attention = 0;
        for (id, entry) in &self.hosts {
            let Some(snapshot) = &entry.snapshot else {
                continue;
            };
            if !hosts.and_then(|s| s.host(id)).is_some_and(|h| {
                h.state == HostConnState::Online && h.generation == Some(snapshot.generation)
            }) {
                continue;
            }
            if snapshot.auto_update == Some(AutoUpdate::Failed) {
                attention += 1;
            } else if let Some(app) = &snapshot.app {
                if matches!(
                    app.phase.as_str(),
                    "awaiting_confirmation" | "awaiting_host_confirmation" | "failed" | "error"
                ) {
                    attention += 1;
                } else if app.can_download || app.can_restart {
                    available += 1;
                }
            }
            for harness in snapshot.harnesses.iter().flatten() {
                if harness.skipped || harness.busy {
                    continue;
                }
                if harness.failed {
                    attention += 1;
                } else if harness.can_update {
                    available += 1;
                }
            }
        }
        (available, attention)
    }

    pub(crate) fn checking(&self) -> bool {
        self.hosts.values().any(|h| {
            h.check_after_status
                || h.pending
                    .is_some_and(|(_, cmd)| matches!(cmd, Command::Check | Command::CheckHarnesses))
        })
    }
}

fn state_entry_matches(generation: Option<u64>, entry: &Host) -> bool {
    entry
        .snapshot
        .as_ref()
        .is_none_or(|s| generation.is_none_or(|current| current == s.generation))
}

impl Workbench {
    fn fleet_online(&self, id: &str) -> bool {
        !self.is_remote_workspace()
            && self.live.is_some()
            && self
                .live_hosts
                .snapshot
                .as_ref()
                .and_then(|s| s.host(id))
                .is_some_and(|host| host.state == HostConnState::Online)
    }

    fn send_fleet(&mut self, id: &str, cmd: Command, cx: &mut Context<Self>) {
        if !self.fleet_online(id) {
            return;
        }
        let state = self
            .live_settings
            .system
            .fleet
            .hosts
            .entry(id.to_owned())
            .or_default();
        if let Some((_, running)) = state.pending
            && !matches!((running,cmd),(Command::Update(a),Command::Stop(b)) if a==b)
        {
            if running == Command::Status && cmd == Command::Check {
                state.check_after_status = true;
            }
            return;
        }
        let mut payload = json!({"action":"fleetUpdates","hostId":id,"operation":cmd.name()});
        if cmd.changes() {
            let Some(snapshot) = &state.snapshot else {
                return;
            };
            payload["generation"] = json!(snapshot.generation);
            payload["revision"] = json!(snapshot.revision);
            payload["confirmed"] = json!(true);
            if let Some(i) = cmd.index() {
                payload["index"] = json!(i);
            }
        }
        let token = self.send_service("hosts", 0, payload, cx);
        let state = self
            .live_settings
            .system
            .fleet
            .hosts
            .entry(id.to_owned())
            .or_default();
        state.failed = token.is_none();
        state.pending = token.map(|id| (id, cmd));
        state.epoch = self.settings.scroll_epoch;
        cx.notify();
    }

    fn fleet_action(
        &mut self,
        id: &str,
        cmd: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !cmd.changes() {
            self.send_fleet(id, cmd, cx);
            return;
        }
        let Some(host) = self.live_hosts.snapshot.as_ref().and_then(|s| s.host(id)) else {
            return;
        };
        let Some(snapshot) = self
            .live_settings
            .system
            .fleet
            .hosts
            .get(id)
            .and_then(|h| h.snapshot.as_ref())
        else {
            return;
        };
        let t = self.theme;
        let detail = if let Some(i) = cmd.index() {
            let Some(h) = snapshot.harnesses.as_ref().and_then(|a| a.get(i)) else {
                return;
            };
            format!("{} · {}", h.id, h.description(t))
        } else {
            let Some(app) = &snapshot.app else {
                return;
            };
            format!("Kettu · {}", app.description(t))
        };
        let title = format!("{} · {}", host.name, cmd.label(t));
        let prompt = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(&detail),
            &[
                PromptButton::cancel(t.tr("Back", "返回")),
                PromptButton::new(cmd.label(t)),
            ],
            cx,
        );
        let revision = snapshot.revision;
        let generation = snapshot.generation;
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            if matches!(prompt.await, Ok(1)) {
                let _ = this.update(cx, |this, cx| {
                    if this.overlay == Some(Overlay::Settings)
                        && this.settings.section == SectionId::Updates
                        && this
                            .live_settings
                            .system
                            .fleet
                            .hosts
                            .get(&id)
                            .and_then(|h| h.snapshot.as_ref())
                            .is_some_and(|s| s.revision == revision && s.generation == generation)
                    {
                        this.send_fleet(&id, cmd, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn ensure_fleet_updates(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || self.is_remote_workspace() || !self.services_ready() {
            return;
        }
        self.load_live_hosts(cx);
        let Some(snapshot) = self.live_hosts.snapshot.as_ref() else {
            return;
        };
        let state = &mut self.live_settings.system.fleet;
        state.hosts.retain(|id, entry| {
            snapshot.host(id).is_some_and(|host| {
                host.state == HostConnState::Online && state_entry_matches(host.generation, entry)
            })
        });
        let ids: Vec<_> = snapshot
            .hosts
            .iter()
            .filter(|h| {
                h.state == HostConnState::Online
                    && state.hosts.get(&h.id).is_none_or(|entry| {
                        entry.pending.is_none() && entry.epoch != self.settings.scroll_epoch
                    })
            })
            .map(|h| h.id.clone())
            .collect();
        for id in ids {
            self.send_fleet(&id, Command::Status, cx);
        }
    }

    pub(super) fn check_fleet_updates(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<_> = self
            .live_settings
            .system
            .fleet
            .hosts
            .keys()
            .cloned()
            .collect();
        for id in ids {
            self.send_fleet(&id, Command::Check, cx);
        }
    }

    pub(crate) fn receive_fleet_update(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((id, host)) = self
            .live_settings
            .system
            .fleet
            .hosts
            .iter_mut()
            .find(|(_, h)| h.pending.is_some_and(|(tok, _)| tok == token))
        else {
            return false;
        };
        let cmd = host.pending.take().map(|(_, cmd)| cmd);
        host.snapshot = result.as_ref().ok().and_then(|v| Snapshot::accept(v, id));
        host.failed = host.snapshot.is_none();
        if std::mem::take(&mut host.check_after_status) && host.snapshot.is_some() {
            let id = id.clone();
            self.send_fleet(&id, Command::Check, cx);
            return true;
        }
        if let Some(snapshot) = &host.snapshot
            && snapshot.polling()
        {
            let revision = snapshot.revision;
            let id = id.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.overlay == Some(Overlay::Settings)
                        && matches!(this.settings.section, SectionId::Updates | SectionId::About)
                        && this
                            .live_settings
                            .system
                            .fleet
                            .hosts
                            .get(&id)
                            .and_then(|h| h.snapshot.as_ref())
                            .is_some_and(|s| s.revision == revision)
                    {
                        this.send_fleet(&id, Command::Status, cx);
                    }
                });
            })
            .detach();
        }
        if host.failed && cmd.is_some_and(Command::changes) {
            self.notice(self.theme.tr("The paired computer could not apply this update. Refresh and check its permissions.","已配对电脑无法执行该更新，请刷新并检查权限。"),cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn render_fleet_updates(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut group = col();
        let Some(snapshot) = &self.live_hosts.snapshot else {
            return group;
        };
        let hosts: Vec<_> = snapshot.hosts.iter().filter(|h| !h.is_removed()).collect();
        if hosts.is_empty() || self.is_remote_workspace() {
            return group;
        }
        group = group.child(group_head(
            t,
            t.tr("Paired computers", "已配对电脑"),
            Some(hosts.len()),
            None,
            None,
        ));
        let mut list = card(t, false);
        for (index, host) in hosts.into_iter().enumerate() {
            let entry = self.live_settings.system.fleet.hosts.get(&host.id);
            let view = entry.and_then(|entry| entry.snapshot.as_ref());
            let pending = entry.and_then(|e| e.pending.map(|(_, cmd)| cmd));
            let app = view.and_then(|s| s.app.as_ref());
            let mut controls = Vec::new();
            let status = if host.state != HostConnState::Online {
                t.tr("Offline", "离线").to_owned()
            } else if pending.is_some_and(|c| !matches!(c, Command::Update(_))) {
                t.tr("Working…", "处理中…").to_owned()
            } else if let Some(app) = app {
                if pending.is_none() {
                    if app.can_check {
                        controls.push(Command::Check);
                    } else {
                        controls.push(Command::CheckHarnesses);
                        if app.phase != "off" {
                            controls.push(Command::Status);
                        }
                    }
                    if app.can_download {
                        controls.push(Command::Download);
                    }
                    if app.can_restart {
                        controls.push(Command::Restart);
                    }
                    if app.can_now {
                        controls.push(Command::Now);
                    }
                    if app.can_wait {
                        controls.push(Command::WhenIdle);
                    }
                    if app.can_cancel {
                        controls.push(Command::Cancel);
                    }
                }
                app.description(t)
            } else {
                if pending.is_none() {
                    controls.push(Command::CheckHarnesses);
                    controls.push(Command::Status);
                }
                t.tr("App update status unavailable", "无法读取应用更新状态")
                    .to_owned()
            };
            let status = match view.and_then(|s| s.auto_update) {
                Some(phase) if host.state == HostConnState::Online => {
                    let note = match phase {
                        AutoUpdate::Waiting => {
                            t.tr("Waiting for the host to become idle", "正在等待主机空闲")
                        }
                        AutoUpdate::Updating => {
                            t.tr("Updating the SSH daemon…", "正在更新 SSH 服务…")
                        }
                        AutoUpdate::Failed => {
                            t.tr("SSH auto-update failed", "SSH 服务自动更新失败")
                        }
                    };
                    format!("{note} · {status}")
                }
                _ => status,
            };
            let line =
                |label: &str, detail: &str, actions: Vec<Command>, cx: &mut Context<Self>| {
                    let mut buttons = row().flex_wrap().gap(px(6.));
                    for cmd in actions {
                        let id = host.id.clone();
                        let key = gpui::SharedString::from(format!(
                            "fleet-{index}-{}-{}",
                            cmd.name(),
                            cmd.index().unwrap_or_default()
                        ));
                        buttons = buttons.child(secondary_btn(
                            t,
                            key,
                            cmd.label(t),
                            None,
                            cx,
                            move |this, window, cx| this.fleet_action(&id, cmd, window, cx),
                        ));
                    }
                    let line = if self.settings.narrow_page {
                        col().gap(px(8.))
                    } else {
                        row().justify_between().gap(px(16.))
                    };
                    line.child(row_label(t, label, Some(detail))).child(buttons)
                };
            let mut block = col()
                .gap(px(12.))
                .py(px(14.))
                .px(px(16.))
                .when(index > 0, |el| {
                    el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                })
                .child(line(&host.name, &status, controls, cx));
            if let Some(view) = view {
                if let Some(harnesses) = &view.harnesses {
                    for (i, h) in harnesses.iter().enumerate() {
                        let mut actions = Vec::new();
                        if pending == Some(Command::Update(i)) || pending.is_none() && h.busy {
                            actions.push(Command::Stop(i));
                        } else if pending.is_none() {
                            if h.can_update {
                                actions.push(Command::Update(i));
                            }
                            if h.can_skip {
                                actions.push(Command::Skip(i));
                            }
                        }
                        block = block.child(line(&h.id, &h.description(t), actions, cx));
                    }
                } else {
                    block = block.child(row_label(
                        t,
                        "Harness",
                        Some(t.tr("Could not read updates", "无法读取更新")),
                    ));
                }
            }
            list = list.child(block);
        }
        group.child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn about_counts_only_current_actionable_updates_and_failed_or_pending_attention() {
        let mut state = State::default();
        let mut hosts: crate::hosts_live::Snapshot = serde_json::from_value(json!({
            "revision":1,
            "hosts":[{"id":"a","name":"test","platform":"linux","state":"online", "online":true,"generation":9}]
        })).unwrap();
        let harness = |can_update: bool, failed: bool, skipped: bool, busy: bool| {
            json!({
                "id":"codex", "source":"npm", "canUpdate":can_update, "failed":failed, "skipped":skipped, "busy":busy, "canSkip":false,"downgrade":false
            })
        };
        let data = json!({"hostId":"a","generation":9,"revision":8,
            "app":{"phase":"awaiting_host_confirmation","checked":false,"canCheck":false,
                 "canDownload":false,"canRestart":false,"canCancel":true,"canWait":false,
                 "canNow":false,"sessions":0,"terminals":0,"unsaved":0,"systemd":false},
            "harnesses":[harness(true,false,false,false),harness(false,true,false,false),
                harness(true,false,true,false),harness(true,false,false,true),harness(false,false,false,false)]
        });
        state.hosts.insert(
            "a".to_owned(),
            Host {
                snapshot: Snapshot::accept(&data, "a"),
                ..Host::default()
            },
        );
        assert_eq!(state.counts(Some(&hosts)), (1, 2));
        hosts.hosts[0].generation = Some(10);
        assert_eq!(state.counts(Some(&hosts)), (0, 0));
        assert!(!state_entry_matches(Some(10), &state.hosts["a"]));
        assert_eq!(state.counts(None), (0, 0));
    }

    #[test]
    fn polls_only_while_automatic_updates_are_active() {
        let mut data = json!({"hostId":"a","generation":9,"revision":8,"app":null,"harnesses":[]});
        for (phase, polling) in [("waiting", true), ("updating", true), ("failed", false)] {
            data["autoUpdate"] = json!(phase);
            assert_eq!(Snapshot::accept(&data, "a").unwrap().polling(), polling);
        }
        data["autoUpdate"] = json!("private-data");
        assert!(Snapshot::accept(&data, "a").is_none());
    }

    #[test]
    fn rejects_cross_host_or_unbound_results() {
        let mut data = json!({"hostId":"a","generation":9,"revision":8,"app":null,"harnesses":[]});
        assert!(Snapshot::accept(&data, "a").is_some());
        assert!(Snapshot::accept(&data, "b").is_none());
        data["generation"] = json!(0);
        assert!(Snapshot::accept(&data, "a").is_none());
    }
}
