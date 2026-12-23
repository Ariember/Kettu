//! Paired devices list for a remote computer in Settings › Computers › <Host>.
//! Drives `remoteDevices`, `remoteDeviceActivity`, `remoteRenameDevice`, `remoteRemoveDevice`
//! (strictly self-removal only, matching upstream host-admin boundaries), and live pushes.

use std::collections::HashMap;

use gpui::{
    AppContext as _, Context, Div, Entity, FontWeight, SharedString, Window, div, prelude::*, px,
};
use gpui_component::input::InputState;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    HostItem,
    incoming::{device_platform_icon, device_platform_label, now_unix_ms, session_via_short},
    safe_error_message,
    view::{
        BannerTone, PillTone, danger_btn, ghost_btn, primary_btn, render_banner, secondary_btn,
        status_pill, styled_input,
    },
};
use crate::{
    Workbench,
    settings::controls::{card, group_head},
    ui::{Theme, col, icon, row},
    usage_live::{format_local_month_day, format_relative_ago},
};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemotePairedDevice {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) platform: Option<String>,
    #[serde(default)]
    pub(crate) model: Option<String>,
    #[serde(default)]
    pub(crate) added_at: Option<i64>,
    #[serde(default)]
    pub(crate) last_connected_at: Option<i64>,
    #[serde(default)]
    pub(crate) online: bool,
    #[serde(default)]
    pub(crate) other_account: bool,
    #[serde(default)]
    pub(crate) via: Option<String>,
    #[serde(default)]
    pub(crate) self_device: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteDevicesSnapshot {
    pub(crate) host_id: String,
    pub(crate) generation: u64,
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) can_pair: bool,
    #[serde(default)]
    pub(crate) plain_text_key: bool,
    #[serde(default)]
    pub(crate) devices: Vec<RemotePairedDevice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteDeviceActivityItem {
    pub(crate) at: i64,
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) via: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteDeviceActivityReply {
    pub(crate) host_id: String,
    pub(crate) device_id: String,
    #[serde(default)]
    pub(crate) events: Vec<RemoteDeviceActivityItem>,
}

#[derive(Clone, Debug, Deserialize)]
struct RemoteDevicesPush {
    event: String,
    snapshot: RemoteDevicesSnapshot,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteRemoveReply {
    action: String,
    host_id: String,
    removed: bool,
}

pub(crate) struct RenameDraft {
    pub(crate) host_id: String,
    pub(crate) device_id: String,
    pub(crate) input: Entity<InputState>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingSelfRemove {
    pub(crate) host_id: String,
    pub(crate) device_id: String,
    pub(crate) device_name: String,
}

#[derive(Default)]
pub(crate) struct State {
    by_host: HashMap<String, RemoteDevicesSnapshot>,
    loading_host: Option<String>,
    pending_list_token: Option<u32>,
    pending_activity_token: Option<u32>,
    pending_mutate_token: Option<u32>,
    pending_mutate_host: Option<String>,
    pub(crate) expanded_activity: Option<(String, String)>,
    activity: Option<RemoteDeviceActivityReply>,
    pub(crate) rename: Option<RenameDraft>,
    pub(crate) confirm_remove_self: Option<PendingSelfRemove>,
    pub(crate) last_error: Option<(String, String)>,
}

impl State {
    pub(crate) fn snapshot_for(&self, host_id: &str) -> Option<&RemoteDevicesSnapshot> {
        self.by_host.get(host_id)
    }

    pub(crate) fn can_pair_for(&self, host_id: &str) -> bool {
        self.by_host.get(host_id).is_some_and(|snap| snap.can_pair)
    }

    pub(crate) fn needs_load(&self, host: &HostItem) -> bool {
        if !host.online {
            return false;
        }
        if self.loading_host.as_deref() == Some(host.id.as_str()) {
            return false;
        }
        match (self.by_host.get(&host.id), host.generation) {
            (Some(snap), Some(gen_id)) => snap.generation != gen_id,
            (Some(_), None) => false,
            (None, _) => true,
        }
    }

    pub(crate) fn invalidate_offline(&mut self, hosts: &[HostItem]) {
        self.by_host.retain(|host_id, snap| {
            hosts
                .iter()
                .any(|h| h.id == *host_id && h.online && h.generation == Some(snap.generation))
        });
        let host_live = |host_id: &str| {
            hosts.iter().any(|h| h.id == host_id && h.online) && self.by_host.contains_key(host_id)
        };
        if self
            .confirm_remove_self
            .as_ref()
            .is_some_and(|c| !host_live(&c.host_id))
        {
            self.confirm_remove_self = None;
        }
        if self.rename.as_ref().is_some_and(|r| !host_live(&r.host_id)) {
            self.rename = None;
        }
        if self
            .expanded_activity
            .as_ref()
            .is_some_and(|(h, _)| !host_live(h))
        {
            self.expanded_activity = None;
            self.activity = None;
        }
    }

    fn apply_snapshot(&mut self, snap: RemoteDevicesSnapshot) {
        let host_id = snap.host_id.clone();
        if self.confirm_remove_self.as_ref().is_some_and(|c| {
            c.host_id == host_id && remove_self_payload(&snap, &c.device_id).is_none()
        }) {
            self.confirm_remove_self = None;
        }
        if self.rename.as_ref().is_some_and(|r| {
            r.host_id == host_id && !snap.devices.iter().any(|d| d.id == r.device_id)
        }) {
            self.rename = None;
        }
        self.by_host.insert(host_id, snap);
    }
}

pub(crate) fn remove_self_payload(
    snapshot: &RemoteDevicesSnapshot,
    device_id: &str,
) -> Option<Value> {
    let device = snapshot.devices.iter().find(|d| d.id == device_id)?;
    if !device.self_device {
        return None;
    }
    Some(json!({
        "action": "remoteRemoveDevice",
        "hostId": snapshot.host_id,
        "deviceId": device.id,
        "confirmed": true,
    }))
}

pub(crate) fn rename_device_payload(host_id: &str, device_id: &str, name: &str) -> Option<Value> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 64 || trimmed.contains(char::is_control) {
        return None;
    }
    Some(json!({
        "action": "remoteRenameDevice",
        "hostId": host_id,
        "deviceId": device_id,
        "name": trimmed,
    }))
}

fn activity_kind_label(t: Theme, kind: &str) -> String {
    match kind {
        "connected" => t.tr("Connected", "已连接").to_owned(),
        "disconnected" => t.tr("Disconnected", "已断开").to_owned(),
        "paired" => t.tr("Paired", "已配对").to_owned(),
        "renamed" => t.tr("Renamed", "已重命名").to_owned(),
        other => other.to_owned(),
    }
}

impl Workbench {
    pub(crate) fn load_remote_devices(&mut self, host_id: String, cx: &mut Context<Self>) {
        if self.live_hosts.remote_devices.pending_list_token.is_some() {
            return;
        }
        if let Some(token) = self.send_service(
            "hosts",
            0,
            json!({ "action": "remoteDevices", "hostId": host_id }),
            cx,
        ) {
            self.live_hosts.remote_devices.loading_host = Some(host_id);
            self.live_hosts.remote_devices.pending_list_token = Some(token);
            cx.notify();
        }
    }

    pub(crate) fn ensure_remote_devices_loaded(&mut self, host_id: &str, cx: &mut Context<Self>) {
        let needs = self
            .live_hosts
            .snapshot
            .as_ref()
            .and_then(|s| s.host(host_id))
            .is_some_and(|host| self.live_hosts.remote_devices.needs_load(host));
        if needs {
            self.load_remote_devices(host_id.to_owned(), cx);
        }
    }

    pub(crate) fn toggle_remote_device_activity(
        &mut self,
        host_id: String,
        device_id: String,
        cx: &mut Context<Self>,
    ) {
        if self
            .live_hosts
            .remote_devices
            .expanded_activity
            .as_ref()
            .is_some_and(|(h, d)| h == &host_id && d == &device_id)
        {
            self.live_hosts.remote_devices.expanded_activity = None;
            self.live_hosts.remote_devices.activity = None;
            cx.notify();
            return;
        }
        self.live_hosts.remote_devices.expanded_activity =
            Some((host_id.clone(), device_id.clone()));
        self.live_hosts.remote_devices.activity = None;
        if let Some(token) = self.send_service(
            "hosts",
            0,
            json!({
                "action": "remoteDeviceActivity",
                "hostId": host_id,
                "deviceId": device_id,
            }),
            cx,
        ) {
            self.live_hosts.remote_devices.pending_activity_token = Some(token);
        }
        cx.notify();
    }

    pub(crate) fn begin_remote_device_rename(
        &mut self,
        host_id: String,
        device_id: String,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current_name));
        self.live_hosts.remote_devices.rename = Some(RenameDraft {
            host_id,
            device_id,
            input,
        });
        self.live_hosts.remote_devices.confirm_remove_self = None;
        cx.notify();
    }

    pub(crate) fn cancel_remote_device_rename(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.remote_devices.rename.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn commit_remote_device_rename(&mut self, cx: &mut Context<Self>) {
        if self
            .live_hosts
            .remote_devices
            .pending_mutate_token
            .is_some()
        {
            return;
        }
        let Some(draft) = self.live_hosts.remote_devices.rename.take() else {
            return;
        };
        let value = draft.input.read(cx).value().to_string();
        let Some(payload) = rename_device_payload(&draft.host_id, &draft.device_id, &value) else {
            self.live_hosts.remote_devices.last_error =
                Some((draft.host_id, "invalid_request".to_owned()));
            cx.notify();
            return;
        };
        if let Some(token) = self.send_service("hosts", 0, payload, cx) {
            self.live_hosts.remote_devices.pending_mutate_token = Some(token);
            self.live_hosts.remote_devices.pending_mutate_host = Some(draft.host_id);
            self.live_hosts.remote_devices.last_error = None;
            cx.notify();
        }
    }

    pub(crate) fn stage_remove_self_remote_device(
        &mut self,
        host_id: String,
        device_id: String,
        device_name: String,
        cx: &mut Context<Self>,
    ) {
        let allowed = self
            .live_hosts
            .remote_devices
            .snapshot_for(&host_id)
            .and_then(|snap| remove_self_payload(snap, &device_id))
            .is_some();
        if !allowed {
            return;
        }
        self.live_hosts.remote_devices.confirm_remove_self = Some(PendingSelfRemove {
            host_id,
            device_id,
            device_name,
        });
        self.live_hosts.remote_devices.rename = None;
        cx.notify();
    }

    pub(crate) fn cancel_remove_self_remote_device(&mut self, cx: &mut Context<Self>) {
        if self
            .live_hosts
            .remote_devices
            .confirm_remove_self
            .take()
            .is_some()
        {
            cx.notify();
        }
    }

    pub(crate) fn confirm_remove_self_remote_device(&mut self, cx: &mut Context<Self>) {
        if self
            .live_hosts
            .remote_devices
            .pending_mutate_token
            .is_some()
        {
            return;
        }
        let Some(confirm) = self.live_hosts.remote_devices.confirm_remove_self.take() else {
            return;
        };
        let Some(payload) = self
            .live_hosts
            .remote_devices
            .snapshot_for(&confirm.host_id)
            .and_then(|snap| remove_self_payload(snap, &confirm.device_id))
        else {
            return;
        };
        if let Some(token) = self.send_service("hosts", 0, payload, cx) {
            self.live_hosts.remote_devices.pending_mutate_token = Some(token);
            self.live_hosts.remote_devices.pending_mutate_host = Some(confirm.host_id);
            self.live_hosts.remote_devices.last_error = None;
            cx.notify();
        }
    }

    pub(crate) fn dismiss_remote_devices_error(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.remote_devices.last_error.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn receive_remote_devices(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            let Ok(data) = result else {
                return false;
            };
            let Ok(push) = serde_json::from_value::<RemoteDevicesPush>(data.clone()) else {
                return false;
            };
            if push.event != "remoteDevices" {
                return false;
            }
            self.live_hosts.remote_devices.apply_snapshot(push.snapshot);
            cx.notify();
            return true;
        }

        if self.live_hosts.remote_devices.pending_list_token == Some(token) {
            self.live_hosts.remote_devices.pending_list_token = None;
            let host_id = self
                .live_hosts
                .remote_devices
                .loading_host
                .take()
                .unwrap_or_default();
            match result {
                Ok(data) => match serde_json::from_value::<RemoteDevicesSnapshot>(data.clone()) {
                    Ok(snap) => {
                        self.live_hosts.remote_devices.apply_snapshot(snap);
                        self.live_hosts.remote_devices.last_error = None;
                    }
                    Err(_) => {
                        self.live_hosts.remote_devices.last_error =
                            Some((host_id, "request_failed".to_owned()));
                    }
                },
                Err(code) => {
                    self.live_hosts.remote_devices.last_error = Some((host_id, code.clone()));
                }
            }
            cx.notify();
            return true;
        }

        if self.live_hosts.remote_devices.pending_activity_token == Some(token) {
            self.live_hosts.remote_devices.pending_activity_token = None;
            if let Ok(data) = result
                && let Ok(reply) = serde_json::from_value::<RemoteDeviceActivityReply>(data.clone())
            {
                self.live_hosts.remote_devices.activity = Some(reply);
            }
            cx.notify();
            return true;
        }

        if self.live_hosts.remote_devices.pending_mutate_token == Some(token) {
            self.live_hosts.remote_devices.pending_mutate_token = None;
            let host_id = self
                .live_hosts
                .remote_devices
                .pending_mutate_host
                .take()
                .unwrap_or_default();
            match result {
                Ok(data) => {
                    if let Ok(snap) = serde_json::from_value::<RemoteDevicesSnapshot>(data.clone())
                    {
                        self.live_hosts.remote_devices.apply_snapshot(snap);
                        self.live_hosts.remote_devices.last_error = None;
                    } else if let Ok(removed) =
                        serde_json::from_value::<RemoteRemoveReply>(data.clone())
                        && removed.action == "remoteRemoveDevice"
                        && removed.removed
                    {
                        self.live_hosts
                            .remote_devices
                            .by_host
                            .remove(&removed.host_id);
                        self.live_hosts.remote_devices.confirm_remove_self = None;
                        self.live_hosts.remote_devices.last_error = None;
                    }
                }
                Err(code) => {
                    self.live_hosts.remote_devices.last_error = Some((host_id, code.clone()));
                }
            }
            cx.notify();
            return true;
        }

        false
    }

    pub(crate) fn render_remote_devices_section(
        &self,
        host: &HostItem,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !host.online {
            return None;
        }
        let t = self.theme;
        let state = &self.live_hosts.remote_devices;
        let snap = state.snapshot_for(&host.id);
        let loading = state.loading_host.as_deref() == Some(host.id.as_str());
        let refresh_id = host.id.clone();
        let refresh_btn = secondary_btn(
            t,
            "remote-devices-refresh",
            t.tr("Refresh", "刷新"),
            Some("RefreshIcon"),
            cx,
            move |this, _, cx| this.load_remote_devices(refresh_id.clone(), cx),
        );

        let heading = group_head(
            t,
            t.setting("remote.devices.group"),
            snap.map(|s| s.devices.len()).filter(|&n| n > 0),
            Some(refresh_btn.into_any_element()),
            None,
        );

        let mut section = col().child(heading);

        if let Some((err_host, code)) = &state.last_error
            && (err_host.is_empty() || err_host == &host.id)
        {
            section = section.child(render_banner(
                t,
                self.settings.narrow_page,
                BannerTone {
                    bg: t.c("settings-warn-bg"),
                    border: t.c("border-subtle"),
                    fg: t.c("settings-warn-ink"),
                    glyph: "AlertCircleIcon",
                },
                safe_error_message(t, code),
                None,
                None,
                row().child(ghost_btn(
                    t,
                    "remote-devices-dismiss-error",
                    t.tr("Dismiss", "关闭"),
                    cx,
                    |this, _, cx| this.dismiss_remote_devices_error(cx),
                )),
            ));
        }

        let Some(snap) = snap else {
            let load_id = host.id.clone();
            let note = if loading {
                t.tr("Loading paired devices…", "正在加载已配对设备…")
            } else {
                t.tr(
                    "Inspect devices paired with this computer.",
                    "查看已与此电脑配对的设备。",
                )
            };
            section = section.child(
                card(t, false).child(
                    row()
                        .px(px(16.))
                        .py(px(12.))
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .text_size(px(t.ui - 0.5))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(note.to_owned())),
                        )
                        .when(!loading, |el| {
                            el.child(secondary_btn(
                                t,
                                "remote-devices-load",
                                t.tr("Load devices", "加载设备"),
                                None,
                                cx,
                                move |this, _, cx| this.load_remote_devices(load_id.clone(), cx),
                            ))
                        }),
                ),
            );
            return Some(section);
        };

        let now = now_unix_ms();
        if snap.state != "running" || snap.plain_text_key {
            let mut badges = row().mt(px(6.)).gap(px(6.)).flex_wrap();
            if snap.state != "running" {
                badges = badges.child(status_pill(t, PillTone::Neutral, &snap.state));
            }
            if snap.plain_text_key {
                badges = badges.child(status_pill(
                    t,
                    PillTone::Warning,
                    t.tr("Plaintext identity key", "明文身份密钥"),
                ));
            }
            section = section.child(badges);
        }
        let mut list = card(t, false);
        if snap.devices.is_empty() {
            list = list.child(
                div()
                    .px(px(16.))
                    .py(px(14.))
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(
                        t.setting("remote.devices.emptyTitle").to_owned(),
                    )),
            );
        } else {
            for (idx, device) in snap.devices.iter().enumerate() {
                let platform = device
                    .platform
                    .as_deref()
                    .filter(|p| !p.is_empty())
                    .unwrap_or(&device.kind);
                let glyph = device_platform_icon(platform);
                let status = if device.online {
                    device
                        .via
                        .as_deref()
                        .map(|via| session_via_short(t, via).to_owned())
                        .unwrap_or_else(|| t.setting("remote.devices.online").to_owned())
                } else if let Some(at) = device.last_connected_at {
                    format_relative_ago(at, now, t)
                } else if let Some(at) = device.added_at {
                    t.setting("hosts.page.added")
                        .replace("{{date}}", &format_local_month_day(at, t))
                } else {
                    t.setting("remote.devices.neverSeen").to_owned()
                };

                let editing = state
                    .rename
                    .as_ref()
                    .filter(|r| r.host_id == host.id && r.device_id == device.id);

                let host_id_act = host.id.clone();
                let dev_id_act = device.id.clone();
                let host_id_ren = host.id.clone();
                let dev_id_ren = device.id.clone();
                let dev_name_ren = device.name.clone();
                let host_id_rem = host.id.clone();
                let dev_id_rem = device.id.clone();
                let dev_name_rem = device.name.clone();

                let mut actions = row().flex_wrap().gap(px(6.));
                if editing.is_some() {
                    actions = actions
                        .child(primary_btn(
                            t,
                            ("remote-dev-rename-save", idx),
                            t.setting("hosts.page.save"),
                            None,
                            cx,
                            |this, _, cx| this.commit_remote_device_rename(cx),
                        ))
                        .child(ghost_btn(
                            t,
                            ("remote-dev-rename-cancel", idx),
                            t.tr("Cancel", "取消"),
                            cx,
                            |this, _, cx| this.cancel_remote_device_rename(cx),
                        ));
                } else {
                    actions = actions
                        .child(ghost_btn(
                            t,
                            ("remote-dev-activity", idx),
                            t.tr("Activity", "连接记录"),
                            cx,
                            move |this, _, cx| {
                                this.toggle_remote_device_activity(
                                    host_id_act.clone(),
                                    dev_id_act.clone(),
                                    cx,
                                );
                            },
                        ))
                        .child(ghost_btn(
                            t,
                            ("remote-dev-rename", idx),
                            t.tr("Rename", "重命名"),
                            cx,
                            move |this, window, cx| {
                                this.begin_remote_device_rename(
                                    host_id_ren.clone(),
                                    dev_id_ren.clone(),
                                    dev_name_ren.clone(),
                                    window,
                                    cx,
                                );
                            },
                        ));
                    if device.self_device {
                        actions = actions.child(danger_btn(
                            t,
                            ("remote-dev-remove-self", idx),
                            t.tr("Remove this computer", "移除本机"),
                            false,
                            cx,
                            move |this, _, cx| {
                                this.stage_remove_self_remote_device(
                                    host_id_rem.clone(),
                                    dev_id_rem.clone(),
                                    dev_name_rem.clone(),
                                    cx,
                                );
                            },
                        ));
                    }
                }

                let meta = format!(
                    "{}{}",
                    device_platform_label(platform),
                    device
                        .model
                        .as_deref()
                        .map(|m| format!(" · {m}"))
                        .unwrap_or_default()
                );

                let mut item = col()
                    .px(px(16.))
                    .py(px(10.))
                    .gap(px(6.))
                    .when(idx > 0, |el| {
                        el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                    })
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(10.))
                            .child(icon(glyph, 16., t.c("shell-muted")))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(if let Some(draft) = editing {
                                        styled_input(t, &draft.input, false, false).max_w(px(220.))
                                    } else {
                                        row()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(t.ui - 0.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("shell-strong"))
                                                    .child(SharedString::from(device.name.clone())),
                                            )
                                            .when(device.self_device, |el| {
                                                el.child(status_pill(
                                                    t,
                                                    PillTone::Accent,
                                                    t.tr("This computer", "本机"),
                                                ))
                                            })
                                            .when(device.other_account, |el| {
                                                el.child(status_pill(
                                                    t,
                                                    PillTone::Warning,
                                                    t.setting("remote.devices.otherAccount"),
                                                ))
                                            })
                                    })
                                    .child(
                                        div()
                                            .text_size(px(t.ui - 1.5))
                                            .text_color(t.c("shell-muted"))
                                            .child(SharedString::from(format!(
                                                "{meta} · {status}"
                                            ))),
                                    ),
                            )
                            .child(actions),
                    );

                if state
                    .expanded_activity
                    .as_ref()
                    .is_some_and(|(h, d)| h == &host.id && d == &device.id)
                {
                    let mut activity_box = col()
                        .ml(px(26.))
                        .p(px(10.))
                        .gap(px(4.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"));
                    if let Some(act) = state
                        .activity
                        .as_ref()
                        .filter(|a| a.host_id == host.id && a.device_id == device.id)
                    {
                        if act.events.is_empty() {
                            activity_box = activity_box.child(
                                div()
                                    .text_size(px(t.ui - 1.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(
                                        t.tr("No recent activity.", "暂无最近连接记录。")
                                            .to_owned(),
                                    )),
                            );
                        } else {
                            for event in act.events.iter().take(12) {
                                let via_part = event
                                    .via
                                    .as_deref()
                                    .map(|v| format!(" · {}", session_via_short(t, v)))
                                    .unwrap_or_default();
                                let line = format!(
                                    "{}{via_part} · {}",
                                    activity_kind_label(t, &event.kind),
                                    format_relative_ago(event.at, now, t)
                                );
                                activity_box = activity_box.child(
                                    div()
                                        .text_size(px(t.ui - 1.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(SharedString::from(line)),
                                );
                            }
                        }
                    } else {
                        activity_box = activity_box.child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(
                                    t.tr("Loading activity…", "正在加载记录…").to_owned(),
                                )),
                        );
                    }
                    item = item.child(activity_box);
                }

                list = list.child(item);
            }
        }

        section = section.child(list);

        if let Some(confirm) = &state.confirm_remove_self
            && confirm.host_id == host.id
        {
            let title = if t.zh {
                format!("从“{}”移除本机（{}）？", host.name, confirm.device_name)
            } else {
                format!(
                    "Remove this computer ({}) from {}?",
                    confirm.device_name, host.name
                )
            };
            let detail = t.tr(
                "This computer will disconnect immediately and lose access to that host until paired again.",
                "本机将立即断开连接并失去对该主机的访问权限，之后需重新配对。",
            );
            section = section.child(render_banner(
                t,
                self.settings.narrow_page,
                BannerTone {
                    bg: t.c("danger-tint"),
                    border: t.c("danger-border"),
                    fg: t.c("danger"),
                    glyph: "Alert02Icon",
                },
                &title,
                Some(detail),
                None,
                row()
                    .gap(px(6.))
                    .child(ghost_btn(
                        t,
                        "remote-dev-remove-self-cancel",
                        t.tr("Cancel", "取消"),
                        cx,
                        |this, _, cx| this.cancel_remove_self_remote_device(cx),
                    ))
                    .child(danger_btn(
                        t,
                        "remote-dev-remove-self-confirm",
                        t.setting("hosts.page.remove.confirm"),
                        true,
                        cx,
                        |this, _, cx| this.confirm_remove_self_remote_device(cx),
                    )),
            ));
        }

        section = section.child(
            div()
                .mt(px(6.))
                .px(px(4.))
                .text_size(px(t.ui - 1.5))
                .line_height(px(16.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(
                    t.tr(
                        "A paired device can only remove itself; remove other devices on the host computer.",
                        "已配对设备只能移除自己；要移除其他设备，请在主机电脑上操作。",
                    )
                    .to_owned(),
                )),
        );

        Some(section)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_devices_snapshot_deserializes_and_enforces_self_only_remove() {
        let snap: RemoteDevicesSnapshot = serde_json::from_value(json!({
            "action": "remoteDevices",
            "hostId": "12121212121212121212121212121212",
            "generation": 3,
            "state": "running",
            "canPair": true,
            "isDaemon": true,
            "plainTextKey": false,
            "service": true,
            "selfDeviceId": "aaaa1111bbbb2222cccc3333dddd4444",
            "devices": [
                {
                    "id": "aaaa1111bbbb2222cccc3333dddd4444",
                    "name": "My Laptop",
                    "kind": "desktop",
                    "platform": "win32",
                    "online": true,
                    "otherAccount": false,
                    "via": "lan",
                    "selfDevice": true
                },
                {
                    "id": "eeee5555ffff66660000777711118888",
                    "name": "Phone",
                    "kind": "ios",
                    "platform": "ios",
                    "online": false,
                    "otherAccount": false,
                    "selfDevice": false
                }
            ]
        }))
        .unwrap();

        assert!(snap.can_pair);
        assert_eq!(snap.devices.len(), 2);
        assert_eq!(
            remove_self_payload(&snap, "aaaa1111bbbb2222cccc3333dddd4444"),
            Some(json!({
                "action": "remoteRemoveDevice",
                "hostId": "12121212121212121212121212121212",
                "deviceId": "aaaa1111bbbb2222cccc3333dddd4444",
                "confirmed": true
            }))
        );
        // Must refuse generating remove payload for any other device.
        assert!(remove_self_payload(&snap, "eeee5555ffff66660000777711118888").is_none());

        assert_eq!(
            rename_device_payload("host-1", "dev-1", "  Studio Desk  "),
            Some(json!({
                "action": "remoteRenameDevice",
                "hostId": "host-1",
                "deviceId": "dev-1",
                "name": "Studio Desk"
            }))
        );
        assert!(rename_device_payload("host-1", "dev-1", "   ").is_none());
        assert!(rename_device_payload("host-1", "dev-1", "bad\nname").is_none());
    }

    #[test]
    fn invalidate_offline_and_snapshot_updates_clear_stale_self_remove_confirmations() {
        let snap: RemoteDevicesSnapshot = serde_json::from_value(json!({
            "action": "remoteDevices",
            "hostId": "12121212121212121212121212121212",
            "generation": 3,
            "state": "running",
            "canPair": false,
            "isDaemon": true,
            "plainTextKey": false,
            "service": false,
            "selfDeviceId": "aaaa1111bbbb2222cccc3333dddd4444",
            "devices": [
                {
                    "id": "aaaa1111bbbb2222cccc3333dddd4444",
                    "name": "My Laptop",
                    "kind": "desktop",
                    "platform": "win32",
                    "online": true,
                    "otherAccount": false,
                    "selfDevice": true
                }
            ]
        }))
        .unwrap();

        let mut state = State::default();
        state.apply_snapshot(snap.clone());
        state.confirm_remove_self = Some(PendingSelfRemove {
            host_id: snap.host_id.clone(),
            device_id: "aaaa1111bbbb2222cccc3333dddd4444".to_owned(),
            device_name: "My Laptop".to_owned(),
        });
        state.expanded_activity = Some((
            snap.host_id.clone(),
            "aaaa1111bbbb2222cccc3333dddd4444".to_owned(),
        ));

        // Removing the device in a live push clears the staged confirmation.
        let mut emptied = snap.clone();
        emptied.devices.clear();
        state.apply_snapshot(emptied);
        assert!(state.confirm_remove_self.is_none());

        // Host going offline clears snapshot and expanded activity.
        state.apply_snapshot(snap.clone());
        state.confirm_remove_self = Some(PendingSelfRemove {
            host_id: snap.host_id.clone(),
            device_id: "aaaa1111bbbb2222cccc3333dddd4444".to_owned(),
            device_name: "My Laptop".to_owned(),
        });
        state.invalidate_offline(&[]);
        assert!(state.snapshot_for(&snap.host_id).is_none());
        assert!(state.confirm_remove_self.is_none());
        assert!(state.expanded_activity.is_none());
    }
}
