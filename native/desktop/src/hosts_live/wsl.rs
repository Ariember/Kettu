//! Local WSL 2 host discovery, multi-distro adding, and lifecycle management for GPUI `--live`.
//! Drives the `hosts` service's real `wslDistros`, `addWsl`, `cancelWslAdd`, `dismissWslAdd`,
//! `wakeWsl`, `disconnectWsl`, `setWslStartup`, and `uninstallWsl` actions without blocking the UI.

use gpui::{Context, Div, FontWeight, SharedString, Window, div, prelude::*, px};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    HostConnState, HostItem, PendingKind, Snapshot,
    view::{
        BannerTone, PillTone, button, danger_btn, empty_card, ghost_btn, primary_btn,
        render_banner, secondary_btn, status_pill,
    },
};
use crate::{
    Workbench,
    settings::{
        SectionId, SubPage,
        controls::{card, group_head, segmented, setting_row},
    },
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WslStartupMode {
    OnLaunch,
    #[default]
    OnDemand,
    Manual,
}

impl WslStartupMode {
    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::OnLaunch => "on_launch",
            Self::OnDemand => "on_demand",
            Self::Manual => "manual",
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::OnLaunch => t.setting("hosts.page.wsl.startup.on_launch"),
            Self::OnDemand => t.setting("hosts.page.wsl.startup.on_demand"),
            Self::Manual => t.setting("hosts.page.wsl.startup.manual"),
        }
    }

    pub(crate) fn hint(self, t: Theme) -> &'static str {
        match self {
            Self::OnLaunch => t.setting("hosts.page.wsl.startup.hint.on_launch"),
            Self::OnDemand => t.setting("hosts.page.wsl.startup.hint.on_demand"),
            Self::Manual => t.setting("hosts.page.wsl.startup.hint.manual"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WslPauseReason {
    Idle,
    Disconnected,
    StoppedExternally,
}

impl WslPauseReason {
    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Idle => t.setting("hosts.state.wsl.idle"),
            Self::Disconnected => t.setting("hosts.state.wsl.disconnected"),
            Self::StoppedExternally => t.setting("hosts.state.wsl.stopped_externally"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WslRoute {
    pub(crate) distro: String,
    #[serde(default)]
    pub(crate) startup: WslStartupMode,
    #[serde(default)]
    pub(crate) managed_run: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum WslDistroState {
    Running,
    Stopped,
    Installing,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WslDistroItem {
    pub(crate) name: String,
    pub(crate) state: WslDistroState,
    pub(crate) version: u8,
    #[serde(default)]
    pub(crate) is_default: bool,
    #[serde(default)]
    pub(crate) host_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub(crate) enum WslDistrosResult {
    Ok {
        #[serde(default)]
        distros: Vec<WslDistroItem>,
    },
    Failed {
        reason: String,
        #[serde(default)]
        detail: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum WslAddPhase {
    Working,
    Added,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum WslAddStep {
    Waking,
    Connecting,
    Installing,
    Updating,
    Adding,
    Opening,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WslAddEntry {
    pub(crate) pair_id: u64,
    pub(crate) distro: String,
    #[serde(default)]
    pub(crate) startup: WslStartupMode,
    pub(crate) phase: WslAddPhase,
    #[serde(default)]
    pub(crate) step: Option<WslAddStep>,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) from_version: Option<String>,
    #[serde(default)]
    pub(crate) added_host_id: Option<String>,
    #[serde(default)]
    pub(crate) added_host_name: Option<String>,
    #[serde(default)]
    pub(crate) linked: bool,
    #[serde(default)]
    pub(crate) reason: Option<String>,
}

impl WslAddEntry {
    pub(crate) fn is_working(&self) -> bool {
        self.phase == WslAddPhase::Working
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WslDistrosReply {
    action: String,
    distros: WslDistrosResult,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WslManageReply {
    action: String,
    host_id: String,
    ok: bool,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingUninstall {
    pub(crate) host_id: String,
    pub(crate) host_name: String,
    pub(crate) distro: String,
    pub(crate) delete_data: bool,
}

impl PendingUninstall {
    pub(crate) fn payload(&self) -> Value {
        json!({
            "action": "uninstallWsl",
            "hostId": self.host_id,
            "confirmed": true,
            "data": self.delete_data,
        })
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) tab_active: bool,
    pub(crate) distros: Option<WslDistrosResult>,
    pub(crate) loading_distros: bool,
    pub(crate) selected: Vec<String>,
    pub(crate) default_startup: WslStartupMode,
    pending_distros_token: Option<u32>,
    pending_manage_token: Option<u32>,
    pub(crate) busy_host_id: Option<String>,
    pub(crate) manage_error: Option<(String, String)>,
    pub(crate) confirm_uninstall: Option<PendingUninstall>,
}

impl State {
    pub(crate) fn clear_for_dialog_close(&mut self) {
        self.tab_active = false;
        self.selected.clear();
    }

    pub(crate) fn sync_snapshot(&mut self, snapshot: &Snapshot) {
        if let Some(confirm) = &self.confirm_uninstall
            && snapshot.host(&confirm.host_id).is_none()
        {
            self.confirm_uninstall = None;
        }
    }

    fn toggle_selection(&mut self, distro: &str) {
        if let Some(pos) = self
            .selected
            .iter()
            .position(|item| item.eq_ignore_ascii_case(distro))
        {
            self.selected.remove(pos);
        } else {
            self.selected.push(distro.to_owned());
        }
    }

    fn is_selected(&self, distro: &str) -> bool {
        self.selected
            .iter()
            .any(|item| item.eq_ignore_ascii_case(distro))
    }
}

pub(crate) fn wsl_step_text(t: Theme, entry: &WslAddEntry) -> String {
    match entry.step {
        Some(WslAddStep::Waking) | None => t.setting("hosts.add.wsl.steps.waking").to_owned(),
        Some(WslAddStep::Connecting) => t.setting("hosts.add.wsl.steps.connecting").to_owned(),
        Some(WslAddStep::Installing) => t
            .setting("hosts.add.wsl.steps.installing")
            .replace("{{version}}", entry.version.as_deref().unwrap_or("")),
        Some(WslAddStep::Updating) => t
            .setting("hosts.add.wsl.steps.updating")
            .replace("{{from}}", entry.from_version.as_deref().unwrap_or(""))
            .replace("{{to}}", entry.version.as_deref().unwrap_or("")),
        Some(WslAddStep::Adding) => t.setting("hosts.add.wsl.steps.adding").to_owned(),
        Some(WslAddStep::Opening) => t.setting("hosts.add.wsl.steps.opening").to_owned(),
    }
}

pub(crate) fn wsl_failure_message(t: Theme, distro: &str, reason: Option<&str>) -> String {
    let key = match reason {
        Some("wsl_missing") => "hosts.add.wsl.errors.missing",
        Some("wsl_uninitialized") => "hosts.add.wsl.errors.uninitialized",
        Some("wsl_unsupported") => "hosts.add.wsl.errors.unsupported",
        Some("wsl_install") => "hosts.add.wsl.errors.install",
        Some("wsl_not_running") => "hosts.add.wsl.errors.notRunning",
        _ => "hosts.add.wsl.errors.failed",
    };
    t.setting(key).replace("{{distro}}", distro)
}

pub(crate) fn add_wsl_payload(distro: &str, startup: WslStartupMode) -> Value {
    json!({
        "action": "addWsl",
        "distro": distro,
        "startup": startup.as_wire(),
    })
}

pub(crate) fn set_wsl_startup_payload(host_id: &str, startup: WslStartupMode) -> Value {
    json!({
        "action": "setWslStartup",
        "hostId": host_id,
        "startup": startup.as_wire(),
    })
}

impl Workbench {
    pub(crate) fn wsl_supported(&self) -> bool {
        cfg!(target_os = "windows")
    }

    pub(crate) fn open_add_wsl_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.wsl_supported() || self.live_hosts.update_target.is_some() {
            return;
        }
        self.clear_link_input(window, cx);
        self.live_hosts.wsl.tab_active = true;
        self.live_hosts.form_error = None;
        self.live_hosts.confirm_ssh = None;
        if self.live_hosts.wsl.distros.is_none() && !self.live_hosts.wsl.loading_distros {
            self.load_wsl_distros(cx);
        } else {
            cx.notify();
        }
    }

    pub(crate) fn load_wsl_distros(&mut self, cx: &mut Context<Self>) {
        if !self.wsl_supported() || self.live_hosts.wsl.loading_distros {
            return;
        }
        if let Some(token) = self.send_service("hosts", 0, json!({ "action": "wslDistros" }), cx) {
            self.live_hosts.wsl.loading_distros = true;
            self.live_hosts.wsl.pending_distros_token = Some(token);
            cx.notify();
        }
    }

    pub(crate) fn toggle_wsl_distro_selection(&mut self, distro: String, cx: &mut Context<Self>) {
        self.live_hosts.wsl.toggle_selection(&distro);
        cx.notify();
    }

    pub(crate) fn set_wsl_add_startup(&mut self, startup: WslStartupMode, cx: &mut Context<Self>) {
        if self.live_hosts.wsl.default_startup != startup {
            self.live_hosts.wsl.default_startup = startup;
            cx.notify();
        }
    }

    pub(crate) fn start_selected_wsl_adds(&mut self, cx: &mut Context<Self>) {
        if !self.wsl_supported() || self.live_hosts.wsl.selected.is_empty() {
            return;
        }
        let startup = self.live_hosts.wsl.default_startup;
        let targets: Vec<String> = std::mem::take(&mut self.live_hosts.wsl.selected);
        for distro in targets {
            let _ = self.send_service("hosts", 0, add_wsl_payload(&distro, startup), cx);
        }
        cx.notify();
    }

    pub(crate) fn add_single_wsl_distro(&mut self, distro: String, cx: &mut Context<Self>) {
        if !self.wsl_supported() {
            return;
        }
        let startup = self.live_hosts.wsl.default_startup;
        let _ = self.send_service("hosts", 0, add_wsl_payload(&distro, startup), cx);
        cx.notify();
    }

    pub(crate) fn cancel_wsl_add(&mut self, pair_id: u64, cx: &mut Context<Self>) {
        let _ = self.send_service(
            "hosts",
            0,
            json!({ "action": "cancelWslAdd", "pairId": pair_id }),
            cx,
        );
        cx.notify();
    }

    pub(crate) fn dismiss_wsl_adds(&mut self, cx: &mut Context<Self>) {
        let _ = self.send_service("hosts", 0, json!({ "action": "dismissWslAdd" }), cx);
        cx.notify();
    }

    pub(crate) fn wake_wsl_host(&mut self, host_id: String, cx: &mut Context<Self>) {
        self.send_wsl_manage(
            host_id.clone(),
            json!({ "action": "wakeWsl", "hostId": host_id }),
            cx,
        );
    }

    pub(crate) fn disconnect_wsl_host(&mut self, host_id: String, cx: &mut Context<Self>) {
        self.send_wsl_manage(
            host_id.clone(),
            json!({ "action": "disconnectWsl", "hostId": host_id }),
            cx,
        );
    }

    pub(crate) fn set_wsl_host_startup(
        &mut self,
        host_id: String,
        startup: WslStartupMode,
        cx: &mut Context<Self>,
    ) {
        let payload = set_wsl_startup_payload(&host_id, startup);
        self.send_wsl_manage(host_id, payload, cx);
    }

    pub(crate) fn stage_uninstall_wsl_host(&mut self, host_id: String, cx: &mut Context<Self>) {
        let Some(host) = self
            .live_hosts
            .snapshot
            .as_ref()
            .and_then(|s| s.host(&host_id))
        else {
            return;
        };
        let Some(wsl) = &host.wsl else {
            return;
        };
        self.live_hosts.wsl.confirm_uninstall = Some(PendingUninstall {
            host_id: host.id.clone(),
            host_name: host.name.clone(),
            distro: wsl.distro.clone(),
            delete_data: false,
        });
        self.live_hosts.wsl.manage_error = None;
        cx.notify();
    }

    pub(crate) fn toggle_uninstall_wsl_data(&mut self, cx: &mut Context<Self>) {
        if let Some(confirm) = &mut self.live_hosts.wsl.confirm_uninstall {
            confirm.delete_data = !confirm.delete_data;
            cx.notify();
        }
    }

    pub(crate) fn cancel_uninstall_wsl_host(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.wsl.confirm_uninstall.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn confirm_uninstall_wsl_host(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.live_hosts.wsl.confirm_uninstall.take() else {
            return;
        };
        let payload = confirm.payload();
        self.send_wsl_manage(confirm.host_id, payload, cx);
    }

    fn send_wsl_manage(&mut self, host_id: String, payload: Value, cx: &mut Context<Self>) {
        if self.live_hosts.wsl.pending_manage_token.is_some() {
            return;
        }
        if let Some(token) = self.send_service("hosts", 0, payload, cx) {
            self.live_hosts.wsl.pending_manage_token = Some(token);
            self.live_hosts.wsl.busy_host_id = Some(host_id);
            self.live_hosts.wsl.manage_error = None;
            cx.notify();
        }
    }

    pub(super) fn receive_wsl(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if token != 0 && self.live_hosts.wsl.pending_distros_token == Some(token) {
            self.live_hosts.wsl.pending_distros_token = None;
            self.live_hosts.wsl.loading_distros = false;
            match result {
                Ok(data) => match serde_json::from_value::<WslDistrosReply>(data.clone()) {
                    Ok(reply) if reply.action == "wslDistros" => {
                        self.live_hosts.wsl.distros = Some(reply.distros);
                    }
                    _ => {
                        self.live_hosts.wsl.distros = Some(WslDistrosResult::Failed {
                            reason: "failed".to_owned(),
                            detail: None,
                        });
                    }
                },
                Err(code) => {
                    self.live_hosts.wsl.distros = Some(WslDistrosResult::Failed {
                        reason: code.clone(),
                        detail: None,
                    });
                }
            }
            cx.notify();
            return true;
        }

        if token != 0 && self.live_hosts.wsl.pending_manage_token == Some(token) {
            self.live_hosts.wsl.pending_manage_token = None;
            let host_id = self.live_hosts.wsl.busy_host_id.take().unwrap_or_default();
            match result {
                Ok(data) => match serde_json::from_value::<WslManageReply>(data.clone()) {
                    Ok(reply) if reply.ok => {
                        self.live_hosts.wsl.manage_error = None;
                        self.request_hosts(json!({ "action": "refresh" }), PendingKind::Load, cx);
                    }
                    Ok(reply) => {
                        let code = reply.reason.unwrap_or_else(|| reply.action);
                        self.live_hosts.wsl.manage_error = Some((reply.host_id, code));
                    }
                    Err(_) => {
                        self.live_hosts.wsl.manage_error = Some((host_id, "wsl_failed".to_owned()));
                    }
                },
                Err(code) => {
                    self.live_hosts.wsl.manage_error = Some((host_id, code.clone()));
                }
            }
            cx.notify();
            return true;
        }

        false
    }

    pub(crate) fn render_add_wsl_panel(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let wsl = &self.live_hosts.wsl;
        let active_adds: &[WslAddEntry] = self
            .live_hosts
            .snapshot
            .as_ref()
            .map_or(&[], |s| s.wsl_adds.as_slice());

        let header = row()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(SharedString::from(
                        t.setting("hosts.add.wsl.list.label").to_owned(),
                    )),
            )
            .child(secondary_btn(
                t,
                "wsl-refresh-distros",
                t.setting("hosts.add.wsl.list.refresh"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.load_wsl_distros(cx),
            ));

        let startup_options = [
            (WslStartupMode::OnLaunch, WslStartupMode::OnLaunch.label(t)),
            (WslStartupMode::OnDemand, WslStartupMode::OnDemand.label(t)),
            (WslStartupMode::Manual, WslStartupMode::Manual.label(t)),
        ];
        let startup_bar = row()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(
                        t.setting("hosts.add.wsl.startup.label").to_owned(),
                    )),
            )
            .child(segmented(
                t,
                "wsl-add-startup",
                wsl.default_startup,
                &startup_options,
                cx,
                |this, mode, _, cx| this.set_wsl_add_startup(mode, cx),
            ));

        let mut body = col()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(17.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(
                        t.setting("hosts.add.wsl.note").to_owned(),
                    )),
            )
            .child(header)
            .child(startup_bar);

        if wsl.loading_distros {
            body = body.child(
                div()
                    .py(px(16.))
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(
                        t.setting("hosts.add.wsl.list.loading").to_owned(),
                    )),
            );
        } else {
            match &wsl.distros {
                Some(WslDistrosResult::Ok { distros }) if distros.is_empty() => {
                    body = body.child(empty_card(
                        t,
                        "LinuxMark",
                        t.setting("hosts.add.wsl.list.label"),
                        t.setting("hosts.add.wsl.list.empty"),
                        None,
                    ));
                }
                Some(WslDistrosResult::Ok { distros }) => {
                    let mut list = card(t, false);
                    for (idx, distro) in distros.iter().enumerate() {
                        let name = distro.name.clone();
                        let selected = wsl.is_selected(&distro.name);
                        let add_entry = active_adds
                            .iter()
                            .find(|e| e.distro.eq_ignore_ascii_case(&distro.name));
                        let is_wsl1 = distro.version < 2;
                        let already_added = distro.host_id.is_some();

                        let state_text = match distro.state {
                            WslDistroState::Running => t.setting("hosts.add.wsl.state.running"),
                            WslDistroState::Stopped => t.setting("hosts.add.wsl.state.stopped"),
                            WslDistroState::Installing => {
                                t.setting("hosts.add.wsl.state.installing")
                            }
                            WslDistroState::Other => "WSL",
                        };
                        let sub = if is_wsl1 {
                            t.setting("hosts.add.wsl.errors.wsl1Inline")
                                .replace("{{distro}}", &distro.name)
                        } else if let Some(entry) = add_entry {
                            match entry.phase {
                                WslAddPhase::Working => {
                                    format!(
                                        "{} · {}",
                                        wsl_step_text(t, entry),
                                        entry.startup.label(t)
                                    )
                                }
                                WslAddPhase::Added if entry.linked => {
                                    t.setting("hosts.add.wsl.list.linkedExisting").replace(
                                        "{{name}}",
                                        entry.added_host_name.as_deref().unwrap_or(&distro.name),
                                    )
                                }
                                WslAddPhase::Added => {
                                    t.setting("hosts.add.wsl.list.added").to_owned()
                                }
                                WslAddPhase::Failed => {
                                    wsl_failure_message(t, &distro.name, entry.reason.as_deref())
                                }
                                WslAddPhase::Cancelled => t.tr("Cancelled", "已取消").to_owned(),
                            }
                        } else {
                            format!("WSL {} · {state_text}", distro.version)
                        };

                        let end = if let Some(entry) = add_entry {
                            if entry.is_working() {
                                let pair_id = entry.pair_id;
                                ghost_btn(
                                    t,
                                    ("wsl-cancel-add", idx),
                                    t.tr("Cancel", "取消"),
                                    cx,
                                    move |this, _, cx| this.cancel_wsl_add(pair_id, cx),
                                )
                                .into_any_element()
                            } else if entry.phase == WslAddPhase::Added {
                                if let Some(added_id) = entry.added_host_id.clone() {
                                    let open_aria = t
                                        .setting("hosts.add.wsl.list.openHost")
                                        .replace("{{distro}}", &distro.name);
                                    secondary_btn(
                                        t,
                                        ("wsl-open-added", idx),
                                        t.setting("hosts.add.wsl.list.added"),
                                        None,
                                        cx,
                                        move |this, window, cx| {
                                            this.close_add_computer(window, cx);
                                            this.settings.open_section(SectionId::Remote);
                                            this.settings.subpage =
                                                Some(SubPage::HostDetail(added_id.clone()));
                                            this.ensure_remote_devices_loaded(&added_id, cx);
                                            cx.notify();
                                        },
                                    )
                                    .aria_label(SharedString::from(open_aria))
                                    .into_any_element()
                                } else {
                                    status_pill(
                                        t,
                                        PillTone::Success,
                                        t.setting("hosts.add.wsl.list.added"),
                                    )
                                    .into_any_element()
                                }
                            } else {
                                let retry_name = name.clone();
                                secondary_btn(
                                    t,
                                    ("wsl-retry-add", idx),
                                    t.setting("hosts.add.retry"),
                                    None,
                                    cx,
                                    move |this, _, cx| {
                                        this.add_single_wsl_distro(retry_name.clone(), cx)
                                    },
                                )
                                .into_any_element()
                            }
                        } else if already_added {
                            status_pill(t, PillTone::Success, t.setting("hosts.add.wsl.list.added"))
                                .into_any_element()
                        } else if is_wsl1 {
                            status_pill(t, PillTone::Warning, "WSL 1").into_any_element()
                        } else {
                            let toggle_name = name.clone();
                            let pick_label = if selected {
                                t.tr("Selected", "已选")
                            } else {
                                t.tr("Select", "选择")
                            };
                            button(t, ("wsl-select-distro", idx), pick_label)
                                .h(px(26.))
                                .px(px(10.))
                                .rounded(px(6.))
                                .bg(if selected {
                                    t.c("shell-accent-soft")
                                } else {
                                    t.c("bg-surface")
                                })
                                .border_1()
                                .border_color(if selected {
                                    t.c("control-on")
                                } else {
                                    t.c("border-default")
                                })
                                .text_size(px(t.ui - 1.))
                                .text_color(if selected {
                                    t.c("control-on")
                                } else {
                                    t.c("shell-ink")
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_wsl_distro_selection(toggle_name.clone(), cx);
                                }))
                                .child(SharedString::from(pick_label.to_owned()))
                                .into_any_element()
                        };

                        list = list.child(
                            row()
                                .px(px(14.))
                                .py(px(10.))
                                .gap(px(10.))
                                .when(idx > 0, |el| {
                                    el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                                })
                                .child(icon("LinuxMark", 16., t.c("shell-muted")))
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(
                                            row()
                                                .gap(px(6.))
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_size(px(t.ui - 0.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(t.c("shell-strong"))
                                                        .child(SharedString::from(name)),
                                                )
                                                .when(distro.is_default, |el| {
                                                    el.child(status_pill(
                                                        t,
                                                        PillTone::Neutral,
                                                        t.setting("hosts.add.wsl.defaultBadge"),
                                                    ))
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(t.ui - 1.5))
                                                .text_color(t.c("shell-muted"))
                                                .child(SharedString::from(sub)),
                                        ),
                                )
                                .child(end),
                        );
                    }
                    body = body.child(list);

                    if !wsl.selected.is_empty() {
                        let add_label = t
                            .setting("hosts.add.wsl.list.addCount")
                            .replace("{{count}}", &wsl.selected.len().to_string());
                        body = body.child(row().justify_end().child(primary_btn(
                            t,
                            "wsl-add-selected",
                            &add_label,
                            Some("Add01Icon"),
                            cx,
                            |this, _, cx| this.start_selected_wsl_adds(cx),
                        )));
                    }
                }
                Some(WslDistrosResult::Failed { reason, detail }) => {
                    let msg = if reason == "wsl_missing" {
                        t.setting("hosts.add.wsl.errors.missing").to_owned()
                    } else {
                        t.setting("hosts.add.wsl.list.failed")
                            .replace("{{detail}}", detail.as_deref().unwrap_or(reason))
                    };
                    body = body.child(render_banner(
                        t,
                        self.settings.narrow_page,
                        BannerTone {
                            bg: t.c("settings-warn-bg"),
                            border: t.c("border-subtle"),
                            fg: t.c("settings-warn-ink"),
                            glyph: "Alert02Icon",
                        },
                        t.setting("hosts.add.wsl.list.label"),
                        Some(&msg),
                        None,
                        row().child(secondary_btn(
                            t,
                            "wsl-retry-list",
                            t.setting("hosts.add.retry"),
                            None,
                            cx,
                            |this, _, cx| this.load_wsl_distros(cx),
                        )),
                    ));
                }
                None => {}
            }
        }

        if active_adds.iter().any(|entry| !entry.is_working()) {
            body = body.child(row().justify_end().child(ghost_btn(
                t,
                "wsl-dismiss-finished",
                t.tr("Clear finished", "清除已完成"),
                cx,
                |this, _, cx| this.dismiss_wsl_adds(cx),
            )));
        }

        body
    }

    pub(crate) fn render_wsl_detail_section(
        &self,
        host: &HostItem,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let wsl = host.wsl.as_ref()?;
        let t = self.theme;
        let rows = self.settings.row_state();
        let busy = self.live_hosts.wsl.busy_host_id.as_deref() == Some(host.id.as_str());

        let mode_text = if wsl.managed_run {
            t.setting("hosts.page.wsl.modeDirect")
        } else {
            t.setting("hosts.page.wsl.modeSystemd")
        };
        let distro_desc = format!("{} · {mode_text}", wsl.distro);

        let host_id_conn = host.id.clone();
        let conn_btn = if host.state == HostConnState::Online {
            danger_btn(
                t,
                "wsl-disconnect",
                t.setting("hosts.page.wsl.disconnect"),
                false,
                cx,
                move |this, _, cx| this.disconnect_wsl_host(host_id_conn.clone(), cx),
            )
            .when(busy, |el| el.opacity(0.5))
            .into_any_element()
        } else {
            primary_btn(
                t,
                "wsl-wake",
                t.setting("hosts.page.wsl.wake"),
                Some("RefreshIcon"),
                cx,
                move |this, _, cx| this.wake_wsl_host(host_id_conn.clone(), cx),
            )
            .when(busy, |el| el.opacity(0.5))
            .into_any_element()
        };

        let startup_control = wsl_host_startup_segmented(t, &host.id, wsl.startup, cx);

        let note = t
            .setting("hosts.page.wsl.note")
            .replace("{{distro}}", &wsl.distro);

        let mut section = col()
            .child(group_head(t, t.setting("hosts.via.wsl"), None, None, None))
            .child(
                card(t, false)
                    .child(setting_row(
                        t,
                        "host-wsl-distro",
                        rows,
                        true,
                        t.setting("hosts.page.wsl.distro"),
                        Some(&distro_desc),
                        conn_btn,
                    ))
                    .child(setting_row(
                        t,
                        "host-wsl-startup",
                        rows,
                        false,
                        t.setting("hosts.page.wsl.startup.name"),
                        Some(wsl.startup.hint(t)),
                        startup_control,
                    )),
            )
            .child(
                div()
                    .mt(px(6.))
                    .px(px(4.))
                    .text_size(px(t.ui - 1.5))
                    .line_height(px(16.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(note)),
            );

        if let Some((err_host, code)) = &self.live_hosts.wsl.manage_error
            && err_host == &host.id
        {
            let err_msg = wsl_failure_message(t, &wsl.distro, Some(code.as_str()));
            section = section.child(render_banner(
                t,
                self.settings.narrow_page,
                BannerTone {
                    bg: t.c("danger-tint"),
                    border: t.c("danger-border"),
                    fg: t.c("danger"),
                    glyph: "AlertCircleIcon",
                },
                t.setting("hosts.via.wsl"),
                Some(&err_msg),
                None,
                row(),
            ));
        }

        let uninstall_id = host.id.clone();
        let uninstall_label = t
            .setting("hosts.page.uninstall.option")
            .replace("{{name}}", &host.name);
        let uninstall_hint = t.setting("hosts.page.uninstall.optionHint");
        section = section.child(card(t, false).mt(px(12.)).child(setting_row(
            t,
            "host-wsl-uninstall",
            rows,
            true,
            &uninstall_label,
            Some(uninstall_hint),
            danger_btn(
                t,
                "wsl-stage-uninstall",
                t.setting("hosts.page.uninstall.confirm"),
                false,
                cx,
                move |this, _, cx| this.stage_uninstall_wsl_host(uninstall_id.clone(), cx),
            ),
        )));

        if let Some(banner) = self.render_wsl_uninstall_confirm(host, cx) {
            section = section.child(banner);
        }

        Some(section)
    }

    pub(crate) fn render_wsl_uninstall_confirm(
        &self,
        host: &HostItem,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let confirm = self.live_hosts.wsl.confirm_uninstall.as_ref()?;
        if confirm.host_id != host.id {
            return None;
        }
        let t = self.theme;
        let title = t
            .setting("hosts.page.uninstall.title")
            .replace("{{name}}", &confirm.host_name);
        let detail = format!(
            "{} ({})",
            t.setting("hosts.page.uninstall.body")
                .replace("{{name}}", &confirm.host_name),
            confirm.distro
        );
        let delete_data = confirm.delete_data;
        let data_label = t.setting("hosts.page.uninstall.data");
        let extra = button(t, "wsl-uninstall-toggle-data", data_label)
            .mt(px(6.))
            .gap(px(6.))
            .text_size(px(t.ui - 1.))
            .text_color(t.c("shell-ink"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_uninstall_wsl_data(cx)))
            .child(icon(
                if delete_data {
                    "CheckmarkSquare02Icon"
                } else {
                    "SquareIcon"
                },
                14.,
                if delete_data {
                    t.c("danger")
                } else {
                    t.c("shell-muted")
                },
            ))
            .child(SharedString::from(data_label.to_owned()))
            .into_any_element();

        let actions = row()
            .gap(px(6.))
            .child(ghost_btn(
                t,
                "wsl-uninstall-cancel",
                t.tr("Cancel", "取消"),
                cx,
                |this, _, cx| this.cancel_uninstall_wsl_host(cx),
            ))
            .child(danger_btn(
                t,
                "wsl-uninstall-confirm",
                t.setting("hosts.page.uninstall.confirm"),
                true,
                cx,
                |this, _, cx| this.confirm_uninstall_wsl_host(cx),
            ));

        Some(render_banner(
            t,
            self.settings.narrow_page,
            BannerTone {
                bg: t.c("danger-tint"),
                border: t.c("danger-border"),
                fg: t.c("danger"),
                glyph: "Alert02Icon",
            },
            &title,
            Some(&detail),
            Some(extra),
            actions,
        ))
    }
}

fn wsl_host_startup_segmented(
    t: Theme,
    host_id: &str,
    current: WslStartupMode,
    cx: &mut Context<Workbench>,
) -> Div {
    let modes = [
        WslStartupMode::OnLaunch,
        WslStartupMode::OnDemand,
        WslStartupMode::Manual,
    ];
    let mut bar = row()
        .p(px(2.))
        .gap(px(2.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"));
    for (idx, mode) in modes.into_iter().enumerate() {
        let active = current == mode;
        let target_host = host_id.to_owned();
        let label = mode.label(t);
        bar = bar.child(
            button(t, ("wsl-host-startup-opt", idx), label)
                .h(px(24.))
                .px(px(8.))
                .rounded(px(6.))
                .text_size(px(t.ui - 1.))
                .font_weight(if active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .bg(if active {
                    t.c("shell-card")
                } else {
                    gpui::transparent_black()
                })
                .text_color(if active {
                    t.c("shell-strong")
                } else {
                    t.c("shell-muted")
                })
                .hover(|s| s.text_color(t.c("shell-strong")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_wsl_host_startup(target_host.clone(), mode, cx);
                }))
                .child(SharedString::from(label.to_owned())),
        );
    }
    bar
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsl_wire_types_and_payloads_deserialize_and_serialize_cleanly() {
        let route: WslRoute = serde_json::from_value(json!({
            "distro": "Ubuntu-24.04",
            "startup": "on_launch",
            "managedRun": true
        }))
        .unwrap();
        assert_eq!(route.distro, "Ubuntu-24.04");
        assert_eq!(route.startup, WslStartupMode::OnLaunch);
        assert!(route.managed_run);

        let reply: WslDistrosReply = serde_json::from_value(json!({
            "action": "wslDistros",
            "distros": {
                "state": "ok",
                "distros": [
                    { "name": "Ubuntu-24.04", "state": "running", "version": 2, "isDefault": true, "hostId": "abcd" },
                    { "name": "Debian", "state": "stopped", "version": 2 }
                ]
            }
        }))
        .unwrap();
        match reply.distros {
            WslDistrosResult::Ok { distros } => {
                assert_eq!(distros.len(), 2);
                assert!(distros[0].is_default);
                assert_eq!(distros[0].host_id.as_deref(), Some("abcd"));
                assert_eq!(distros[1].state, WslDistroState::Stopped);
            }
            WslDistrosResult::Failed { .. } => panic!("expected ok distros"),
        }

        let entry: WslAddEntry = serde_json::from_value(json!({
            "pairId": 9,
            "distro": "Debian",
            "startup": "on_demand",
            "phase": "added",
            "addedHostId": "1111",
            "addedHostName": "Debian",
            "linked": true
        }))
        .unwrap();
        assert!(!entry.is_working());
        assert!(entry.linked);

        assert_eq!(
            add_wsl_payload("Debian", WslStartupMode::Manual),
            json!({ "action": "addWsl", "distro": "Debian", "startup": "manual" })
        );
        assert_eq!(
            set_wsl_startup_payload("host-1", WslStartupMode::OnLaunch),
            json!({ "action": "setWslStartup", "hostId": "host-1", "startup": "on_launch" })
        );

        let confirm = PendingUninstall {
            host_id: "host-1".to_owned(),
            host_name: "Ubuntu".to_owned(),
            distro: "Ubuntu-24.04".to_owned(),
            delete_data: true,
        };
        assert_eq!(
            confirm.payload(),
            json!({
                "action": "uninstallWsl",
                "hostId": "host-1",
                "confirmed": true,
                "data": true
            })
        );
    }

    #[test]
    fn wsl_selection_toggles_case_insensitively() {
        let mut state = State::default();
        state.toggle_selection("Ubuntu-24.04");
        assert!(state.is_selected("ubuntu-24.04"));
        assert_eq!(state.selected.len(), 1);
        state.toggle_selection("ubuntu-24.04");
        assert!(!state.is_selected("Ubuntu-24.04"));
        assert!(state.selected.is_empty());
    }
}
