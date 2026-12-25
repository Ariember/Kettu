//! Cross-host client port tunnels and remote loopback port discovery state and GPUI view.
//! Mirrors upstream `src/renderer/src/features/settings/remote-data-section.tsx` and
//! `src/shared/remote-settings-inputs.ts` over the desktop-local `tunnels` service.

use std::rc::Rc;

use gpui::{
    AppContext as _, ClipboardItem, Context, Div, Entity, FontWeight, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Workbench,
    hosts_live::{HostConnState, HostItem},
    settings::controls::{
        PillTone, RowState, card, ghost_btn, group_head, secondary_btn, setting_block_row,
        setting_row, status_pill, switch_btn,
    },
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteActiveForward {
    #[allow(dead_code)]
    pub(crate) id: String,
    pub(crate) device_id: String,
    pub(crate) device_name: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) via: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) opened_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteDiscoveredPort {
    pub(crate) port: u16,
    pub(crate) host: String,
    #[serde(default)]
    pub(crate) process: Option<String>,
}

impl RemoteDiscoveredPort {
    pub(crate) fn display_port(&self) -> String {
        if self.host == "::1" {
            format!("[::1]:{}", self.port)
        } else {
            format!(":{}", self.port)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClientForwardTunnel {
    pub(crate) id: String,
    #[allow(dead_code)]
    pub(crate) host_id: String,
    pub(crate) local_host: String,
    pub(crate) local_port: u16,
    pub(crate) remote_host: String,
    pub(crate) remote_port: u16,
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) created_at: Option<i64>,
}

impl ClientForwardTunnel {
    pub(crate) fn local_endpoint(&self) -> String {
        format_endpoint(&self.local_host, self.local_port)
    }

    pub(crate) fn remote_endpoint(&self) -> String {
        format_endpoint(&self.remote_host, self.remote_port)
    }

    pub(crate) fn local_url(&self) -> String {
        format!("http://{}", self.local_endpoint())
    }
}

fn format_endpoint(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostTunnelsSnapshot {
    pub(crate) host_id: String,
    pub(crate) generation: u64,
    #[serde(default)]
    pub(crate) remote_data_control: bool,
    #[serde(default)]
    pub(crate) allow_user_forwards: bool,
    #[serde(default)]
    pub(crate) allow_lan_forwards: bool,
    #[serde(default)]
    pub(crate) active_forwards: Vec<RemoteActiveForward>,
    #[serde(default)]
    pub(crate) ports: Vec<RemoteDiscoveredPort>,
    #[serde(default)]
    pub(crate) ports_error: Option<String>,
    #[serde(default)]
    pub(crate) client_tunnels: Vec<ClientForwardTunnel>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
enum HostTunnelsReply {
    Wrapped {
        snapshot: HostTunnelsSnapshot,
        #[serde(default)]
        opened: Option<ClientForwardTunnel>,
        #[serde(default, rename = "closedId")]
        #[allow(dead_code)]
        closed_id: Option<String>,
    },
    Direct(HostTunnelsSnapshot),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CustomForwardTarget {
    pub(crate) remote_host: Option<String>,
    pub(crate) remote_port: u16,
}

/// Parses `port` or `host:port` (when LAN forwards are enabled), matching
/// `parseCustomForwardTarget` in `src/shared/remote-settings-inputs.ts`.
pub(crate) fn parse_custom_forward_target(
    raw: &str,
    allow_lan: bool,
) -> Option<CustomForwardTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || raw.chars().any(char::is_control) {
        return None;
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let port = trimmed.parse::<u16>().ok()?;
        return (port >= 1).then_some(CustomForwardTarget {
            remote_host: None,
            remote_port: port,
        });
    }
    let idx = trimmed.rfind(':')?;
    if idx == 0 {
        return None;
    }
    let raw_host = trimmed[..idx].trim();
    let host = raw_host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw_host)
        .trim();
    let port_str = trimmed[idx + 1..].trim();
    if host.is_empty()
        || host.chars().any(char::is_whitespace)
        || port_str.is_empty()
        || !port_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let port = port_str.parse::<u16>().ok()?;
    if port == 0 {
        return None;
    }
    let is_loopback = host == "127.0.0.1" || host == "::1" || host == "localhost";
    if !is_loopback && !allow_lan {
        return None;
    }
    let normalized_host = if host == "localhost" {
        "127.0.0.1".to_owned()
    } else {
        host.to_owned()
    };
    Some(CustomForwardTarget {
        remote_host: Some(normalized_host),
        remote_port: port,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActiveForwardGroup {
    pub(crate) device_id: String,
    pub(crate) device_name: String,
    pub(crate) via: String,
    pub(crate) endpoints: Vec<String>,
}

/// Groups active inbound port forwards by device while preserving arrival order.
pub(crate) fn group_active_forwards(entries: &[RemoteActiveForward]) -> Vec<ActiveForwardGroup> {
    let mut groups: Vec<ActiveForwardGroup> = Vec::new();
    for entry in entries {
        let endpoint = if entry.host == "127.0.0.1" || entry.host == "::1" || entry.host.is_empty()
        {
            format!(":{}", entry.port)
        } else {
            format_endpoint(&entry.host, entry.port)
        };
        if let Some(group) = groups.iter_mut().find(|g| g.device_id == entry.device_id) {
            if !group.endpoints.contains(&endpoint) {
                group.endpoints.push(endpoint);
            }
        } else {
            groups.push(ActiveForwardGroup {
                device_id: entry.device_id.clone(),
                device_name: entry.device_name.clone(),
                via: entry.via.clone(),
                endpoints: vec![endpoint],
            });
        }
    }
    groups
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingTunnelOp {
    Status,
    RefreshPorts,
    OpenTunnel,
    CloseTunnel,
    SetToggle,
    DisconnectAll,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TunnelError {
    Code(String),
    InvalidTarget { allow_lan: bool },
}

impl TunnelError {
    pub(crate) fn message(&self, t: Theme) -> String {
        match self {
            Self::InvalidTarget { allow_lan: true } => t
                .setting("remote.tunnels.client.invalidTargetLan")
                .to_owned(),
            Self::InvalidTarget { allow_lan: false } => t
                .setting("remote.tunnels.client.invalidTargetLoopback")
                .to_owned(),
            Self::Code(code) => localize_tunnel_error(t, code).to_owned(),
        }
    }
}

pub(crate) fn localize_tunnel_error(t: Theme, code: &str) -> &'static str {
    match code {
        "operation_restricted" => t.tr(
            "Port forwarding is disabled or this target address is not allowed by the remote host.",
            "远端主机已关闭端口转发，或不允许转发该目标地址。",
        ),
        "session_closed" | "agent_unavailable" => t.tr(
            "Connection to the remote host changed. Refresh and try again.",
            "与远端主机的连接已变化，请刷新后重试。",
        ),
        "not_found" => t.tr(
            "That tunnel or remote host is no longer active.",
            "该隧道或远端主机已不存在。",
        ),
        "invalid_request" | "unexpected_field" => {
            t.tr("Invalid port or target address.", "端口号或目标地址无效。")
        }
        "unsupported" | "unsupported_op" => t.tr(
            "Update Kettu on that host to manage port tunnels remotely.",
            "请先更新对方电脑上的 Kettu 以远程管理端口隧道。",
        ),
        _ => t.tr(
            "Could not complete the port tunnel request.",
            "无法完成该端口隧道请求。",
        ),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TunnelNotice {
    Opened { local: String, remote: String },
    Copied(String),
}

impl TunnelNotice {
    pub(crate) fn message(&self, t: Theme) -> String {
        match self {
            Self::Opened { local, remote } => t
                .setting("remote.tunnels.client.openedToast")
                .replace("{{local}}", local)
                .replace("{{remote}}", remote),
            Self::Copied(url) => t
                .setting("remote.tunnels.client.copied")
                .replace("{{url}}", url),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RemoteTunnelAction {
    Refresh,
    OpenPort {
        remote_port: u16,
        remote_host: Option<String>,
    },
    SubmitCustom,
    CloseTunnel(String),
    SetToggle {
        field: &'static str,
        value: bool,
    },
    DisconnectAll,
    CopiedUrl(String),
    DismissError,
    DismissNotice,
}

#[derive(Default)]
pub(crate) struct ClientTunnelsState {
    pub(crate) host_id: Option<String>,
    pub(crate) generation: Option<u64>,
    pending: Option<(u32, PendingTunnelOp)>,
    pub(crate) snapshot: Option<HostTunnelsSnapshot>,
    pub(crate) error: Option<TunnelError>,
    pub(crate) notice: Option<TunnelNotice>,
    pub(crate) custom_input: Option<Entity<InputState>>,
    #[allow(dead_code)]
    custom_input_sub: Option<Subscription>,
    custom_input_meta: Option<(bool, bool)>,
    pending_clear_input: bool,
}

impl ClientTunnelsState {
    #[cfg(test)]
    pub(crate) fn pending(&self, token: u32) -> bool {
        token != 0 && self.pending.is_some_and(|(t, _)| t == token)
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn is_refreshing(&self) -> bool {
        matches!(
            self.pending,
            Some((_, PendingTunnelOp::Status | PendingTunnelOp::RefreshPorts))
        )
    }

    pub(crate) fn needs_load(&self) -> bool {
        self.host_id.is_some()
            && self.generation.is_some()
            && self.snapshot.is_none()
            && self.pending.is_none()
            && self.error.is_none()
    }

    pub(crate) fn begin_request(&mut self, token: u32, op: PendingTunnelOp) {
        self.pending = Some((token, op));
        self.error = None;
    }

    pub(crate) fn record_error(&mut self, error: TunnelError) {
        self.pending = None;
        self.notice = None;
        self.error = Some(error);
    }

    pub(crate) fn record_copied(&mut self, url: String) {
        self.notice = Some(TunnelNotice::Copied(url));
    }

    pub(crate) fn dismiss_error(&mut self) -> bool {
        self.error.take().is_some()
    }

    pub(crate) fn dismiss_notice(&mut self) -> bool {
        self.notice.take().is_some()
    }

    pub(crate) fn disconnected(&mut self) {
        self.generation = None;
        self.pending = None;
        self.snapshot = None;
        self.error = None;
        self.notice = None;
        self.pending_clear_input = true;
    }

    /// Synchronizes target host and online generation against the latest `hosts` snapshot.
    /// Returns `true` if the target host or its online generation changed and is now online.
    pub(crate) fn sync_host(&mut self, host_id: &str, hosts: &[HostItem]) -> bool {
        let next_gen = hosts
            .iter()
            .find(|h| h.id == host_id && !h.is_removed() && h.state == HostConnState::Online)
            .and_then(|h| h.generation);
        let same_host = self.host_id.as_deref() == Some(host_id);
        if same_host && self.generation == next_gen {
            return false;
        }
        self.host_id = Some(host_id.to_owned());
        self.disconnected();
        self.generation = next_gen;
        next_gen.is_some()
    }

    pub(crate) fn receive(&mut self, token: u32, result: Result<Value, String>) -> bool {
        let Some((_, _op)) = self.pending.take_if(|(t, _)| *t == token) else {
            return false;
        };
        let Some(expected_host) = self.host_id.as_deref() else {
            return true;
        };
        let Some(expected_gen) = self.generation else {
            return true;
        };
        match result {
            Ok(value) => match serde_json::from_value::<HostTunnelsReply>(value) {
                Ok(reply) => {
                    let (snapshot, opened, _closed_id) = match reply {
                        HostTunnelsReply::Wrapped {
                            snapshot,
                            opened,
                            closed_id,
                        } => (snapshot, opened, closed_id),
                        HostTunnelsReply::Direct(snapshot) => (snapshot, None, None),
                    };
                    if snapshot.host_id != expected_host
                        || snapshot.generation == 0
                        || snapshot.generation != expected_gen
                    {
                        self.error = Some(TunnelError::Code("session_closed".to_owned()));
                        return true;
                    }
                    if let Some(tunnel) = opened {
                        self.notice = Some(TunnelNotice::Opened {
                            local: tunnel.local_endpoint(),
                            remote: tunnel.remote_endpoint(),
                        });
                        self.pending_clear_input = true;
                    }
                    self.snapshot = Some(snapshot);
                    self.error = None;
                }
                Err(_) => {
                    self.error = Some(TunnelError::Code("request_failed".to_owned()));
                }
            },
            Err(code) => {
                self.notice = None;
                self.error = Some(TunnelError::Code(code));
            }
        }
        true
    }

    pub(crate) fn status_payload(&self) -> Option<Value> {
        let host_id = self.host_id.as_deref()?;
        let generation = self.generation?;
        Some(json!({
            "op": "status",
            "hostId": host_id,
            "generation": generation,
        }))
    }

    pub(crate) fn refresh_ports_payload(&self) -> Option<Value> {
        let host_id = self.host_id.as_deref()?;
        let generation = self.generation?;
        Some(json!({
            "op": "refreshPorts",
            "hostId": host_id,
            "generation": generation,
        }))
    }

    pub(crate) fn open_port_payload(
        &self,
        remote_port: u16,
        remote_host: Option<&str>,
    ) -> Option<Value> {
        if self.is_busy() || remote_port == 0 {
            return None;
        }
        let snapshot = self.snapshot.as_ref()?;
        if !snapshot.allow_user_forwards {
            return None;
        }
        let host_id = self.host_id.as_deref()?;
        let generation = self.generation?;
        if snapshot.host_id != host_id || snapshot.generation != generation {
            return None;
        }
        let mut payload = json!({
            "op": "openTunnel",
            "hostId": host_id,
            "generation": generation,
            "remotePort": remote_port,
        });
        if let Some(host) = remote_host {
            let is_loopback = host == "127.0.0.1" || host == "::1" || host == "localhost";
            if !is_loopback && !snapshot.allow_lan_forwards {
                return None;
            }
            payload["remoteHost"] = json!(host);
        }
        Some(payload)
    }

    pub(crate) fn open_custom_payload(&mut self, raw: &str) -> Result<Option<Value>, TunnelError> {
        if self.is_busy() {
            return Ok(None);
        }
        let Some(snapshot) = self.snapshot.as_ref() else {
            return Ok(None);
        };
        if !snapshot.allow_user_forwards {
            return Err(TunnelError::Code("operation_restricted".to_owned()));
        }
        let allow_lan = snapshot.allow_lan_forwards;
        let Some(target) = parse_custom_forward_target(raw, allow_lan) else {
            return Err(TunnelError::InvalidTarget { allow_lan });
        };
        Ok(self.open_port_payload(target.remote_port, target.remote_host.as_deref()))
    }

    pub(crate) fn close_tunnel_payload(&self, tunnel_id: &str) -> Option<Value> {
        if self.is_busy() || tunnel_id.is_empty() {
            return None;
        }
        let snapshot = self.snapshot.as_ref()?;
        let host_id = self.host_id.as_deref()?;
        let generation = self.generation?;
        if snapshot.host_id != host_id || snapshot.generation != generation {
            return None;
        }
        if !snapshot.client_tunnels.iter().any(|t| t.id == tunnel_id) {
            return None;
        }
        Some(json!({
            "op": "closeTunnel",
            "hostId": host_id,
            "generation": generation,
            "tunnelId": tunnel_id,
        }))
    }

    pub(crate) fn set_toggle_payload(&self, field: &'static str, value: bool) -> Option<Value> {
        if self.is_busy() {
            return None;
        }
        if field != "allowUserForwards" && field != "allowLanForwards" {
            return None;
        }
        let snapshot = self.snapshot.as_ref()?;
        if !snapshot.remote_data_control {
            return None;
        }
        let host_id = self.host_id.as_deref()?;
        let generation = self.generation?;
        if snapshot.host_id != host_id || snapshot.generation != generation {
            return None;
        }
        Some(json!({
            "op": "setToggle",
            "hostId": host_id,
            "generation": generation,
            "field": field,
            "value": value,
        }))
    }

    pub(crate) fn disconnect_all_payload(&self) -> Option<Value> {
        if self.is_busy() {
            return None;
        }
        let snapshot = self.snapshot.as_ref()?;
        if !snapshot.remote_data_control || snapshot.active_forwards.is_empty() {
            return None;
        }
        let host_id = self.host_id.as_deref()?;
        let generation = self.generation?;
        if snapshot.host_id != host_id || snapshot.generation != generation {
            return None;
        }
        Some(json!({
            "op": "disconnectAll",
            "hostId": host_id,
            "generation": generation,
            "confirmed": true,
        }))
    }

    /// Ensures the custom port-forward input exists with localized placeholder and IME-safe Enter.
    pub(crate) fn ensure_custom_input(
        &mut self,
        t: Theme,
        window: &mut Window,
        cx: &mut Context<Workbench>,
        on_submit: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    ) {
        let allow_lan = self.snapshot.as_ref().is_some_and(|s| s.allow_lan_forwards);
        let placeholder = if allow_lan {
            t.setting("remote.tunnels.client.customPlaceholderLan")
        } else {
            t.setting("remote.tunnels.client.customPlaceholder")
        };
        if let Some(ent) = &self.custom_input {
            if self.custom_input_meta != Some((t.zh, allow_lan)) {
                ent.update(cx, |state, cx| {
                    state.set_placeholder(placeholder, window, cx)
                });
                self.custom_input_meta = Some((t.zh, allow_lan));
            }
            if self.pending_clear_input {
                self.pending_clear_input = false;
                if !ent.read(cx).is_composing() {
                    ent.update(cx, |state, cx| state.set_value("", window, cx));
                }
            }
            return;
        }
        let ent = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(&ent, window, move |app, input, ev: &InputEvent, win, cx| {
            if let InputEvent::PressEnter { .. } = ev
                && !input.read(cx).is_composing()
            {
                on_submit(app, win, cx);
            }
        });
        self.custom_input = Some(ent);
        self.custom_input_sub = Some(sub);
        self.custom_input_meta = Some((t.zh, allow_lan));
        self.pending_clear_input = false;
    }

    pub(crate) fn custom_input_value(&self, cx: &Context<Workbench>) -> String {
        self.custom_input
            .as_ref()
            .map(|ent| ent.read(cx).value().to_string())
            .unwrap_or_default()
    }
}

pub(crate) type RemoteTunnelActionHandler =
    Rc<dyn Fn(&mut Workbench, RemoteTunnelAction, &mut Window, &mut Context<Workbench>)>;

/// Renders the cross-host Port Tunnels, Discovered Loopback Ports, and Client Tunnels section
/// for a selected remote host in Settings > Remote access.
pub(crate) fn render_remote_tunnels_section(
    t: Theme,
    rows: RowState<'_>,
    host_name: &str,
    code_family: &str,
    state: &ClientTunnelsState,
    cx: &mut Context<Workbench>,
    on_action: RemoteTunnelActionHandler,
) -> Div {
    let busy = state.is_busy();
    let mut section = col().child(group_head(
        t,
        t.setting("remote.tunnels.group"),
        None,
        None,
        Some(t.setting("remote.tunnels.description")),
    ));

    let Some(snapshot) = state.snapshot.as_ref() else {
        let placeholder_text = if state.generation.is_none() {
            t.tr(
                "Connect to this computer to inspect listening ports and open local tunnels.",
                "连接到该电脑后即可查看监听端口并建立本地转发隧道。",
            )
            .to_owned()
        } else if let Some(err) = state.error.as_ref() {
            err.message(t)
        } else {
            t.tr("Loading port tunnels…", "正在加载端口隧道…")
                .to_owned()
        };
        let retry_action = Rc::clone(&on_action);
        let mut body = card(t, false).child(
            row()
                .justify_between()
                .gap(px(12.))
                .px(px(16.))
                .py(px(14.))
                .child(super::super::view::description(t, placeholder_text))
                .when(state.generation.is_some() && !busy, |el| {
                    el.child(secondary_btn(
                        t,
                        "remote-tunnels-retry",
                        t.setting("remote.tunnels.discovery.refresh"),
                        Some("RefreshIcon"),
                        cx,
                        move |app, win, cx| retry_action(app, RemoteTunnelAction::Refresh, win, cx),
                    ))
                }),
        );
        if state.error.is_some() {
            let dismiss_action = Rc::clone(&on_action);
            body = body.child(row().justify_end().px(px(16.)).pb(px(10.)).child(ghost_btn(
                t,
                "remote-tunnels-dismiss-load-err",
                t.tr("Dismiss", "关闭"),
                cx,
                move |app, win, cx| dismiss_action(app, RemoteTunnelAction::DismissError, win, cx),
            )));
        }
        return section.child(body);
    };

    let remote_control = snapshot.remote_data_control;
    let allow = snapshot.allow_user_forwards;
    let lan = snapshot.allow_lan_forwards;
    let state_label = if allow {
        t.setting("remote.tunnels.stateOn")
    } else {
        t.setting("remote.tunnels.stateOff")
    };
    let toggle_desc = if !remote_control {
        t.setting("remote.tunnels.readOnlyHostLine")
            .replace("{{host}}", host_name)
            .replace("{{state}}", state_label)
    } else if allow {
        t.setting("remote.tunnels.toggle.activeDescription")
            .to_owned()
    } else {
        t.setting("remote.tunnels.toggle.description").to_owned()
    };

    let toggle_action = Rc::clone(&on_action);
    let toggle_control = row()
        .gap(px(8.))
        .when(allow && remote_control, |el| {
            el.child(status_pill(
                t,
                PillTone::Success,
                t.setting("remote.tunnels.stateOn"),
            ))
        })
        .child(
            switch_btn(
                t,
                "remote-host-user-forwards",
                allow,
                !remote_control || busy,
                cx,
                move |app, win, cx| {
                    toggle_action(
                        app,
                        RemoteTunnelAction::SetToggle {
                            field: "allowUserForwards",
                            value: !allow,
                        },
                        win,
                        cx,
                    )
                },
            )
            .aria_label(t.setting("remote.tunnels.toggle.name")),
        );

    let mut tunnels_card = card(t, false).child(setting_row(
        t,
        "remote-host-tunnels-toggle",
        rows,
        true,
        t.setting("remote.tunnels.toggle.name"),
        Some(&toggle_desc),
        toggle_control,
    ));

    if !remote_control {
        tunnels_card = tunnels_card.child(
            row()
                .mx(px(16.))
                .mb(px(14.))
                .px(px(12.))
                .py(px(10.))
                .rounded(px(8.))
                .bg(t.c("settings-warn-bg"))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("settings-warn-ink"))
                .child(t.setting("remote.tunnels.readOnlyBanner")),
        );
    }

    if remote_control && allow {
        let lan_action = Rc::clone(&on_action);
        tunnels_card = tunnels_card.child(setting_row(
            t,
            "remote-host-lan-forwards",
            rows,
            false,
            t.setting("remote.tunnels.lan.name"),
            Some(t.setting("remote.tunnels.lan.description")),
            switch_btn(
                t,
                "remote-host-lan-forwards-switch",
                lan,
                busy,
                cx,
                move |app, win, cx| {
                    lan_action(
                        app,
                        RemoteTunnelAction::SetToggle {
                            field: "allowLanForwards",
                            value: !lan,
                        },
                        win,
                        cx,
                    )
                },
            )
            .aria_label(t.setting("remote.tunnels.lan.name")),
        ));

        let groups = group_active_forwards(&snapshot.active_forwards);
        let active_summary = if groups.is_empty() {
            t.setting("remote.tunnels.active.empty").to_owned()
        } else {
            groups
                .iter()
                .map(|g| {
                    let via = if g.via == "direct" {
                        t.setting("remote.tunnels.active.viaDirect")
                    } else {
                        t.setting("remote.tunnels.active.viaRelay")
                    };
                    let prefix = t
                        .setting("remote.tunnels.active.deviceSummary")
                        .replace("{{device}}", &g.device_name)
                        .replace("{{via}}", via);
                    format!("{prefix} {}", g.endpoints.join(" "))
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let disconnect_action = Rc::clone(&on_action);
        let disconnect_ctrl = row().when(!groups.is_empty() && !busy, |el| {
            el.child(secondary_btn(
                t,
                "remote-host-disconnect-forwards",
                t.setting("remote.tunnels.active.disconnectAll"),
                None,
                cx,
                move |app, win, cx| {
                    disconnect_action(app, RemoteTunnelAction::DisconnectAll, win, cx)
                },
            ))
        });
        tunnels_card = tunnels_card.child(setting_row(
            t,
            "remote-host-active-forwards",
            rows,
            false,
            t.setting("remote.tunnels.active.name"),
            Some(&active_summary),
            disconnect_ctrl,
        ));
    }

    if allow {
        let refresh_action = Rc::clone(&on_action);
        let refresh_label = if state.is_refreshing() {
            t.tr("Refreshing…", "刷新中…")
        } else {
            t.setting("remote.tunnels.discovery.refresh")
        };
        let refresh_btn = secondary_btn(
            t,
            "remote-host-refresh-ports",
            refresh_label,
            Some("RefreshIcon"),
            cx,
            move |app, win, cx| refresh_action(app, RemoteTunnelAction::Refresh, win, cx),
        )
        .when(busy, |el| el.opacity(0.5).cursor_default());

        let mut discovery_body = col().w_full().gap(px(10.));

        // 1. Discovered remote loopback ports chips with one-click Forward / active local port badge.
        if snapshot.ports.is_empty() {
            let empty_msg = snapshot
                .ports_error
                .as_deref()
                .map(|code| localize_tunnel_error(t, code))
                .unwrap_or_else(|| t.setting("remote.tunnels.discovery.empty"));
            discovery_body = discovery_body.child(super::super::view::description(t, empty_msg));
        } else {
            let mut chips = row().flex_wrap().gap(px(6.)).w_full();
            for (idx, entry) in snapshot.ports.iter().enumerate() {
                let matched = snapshot.client_tunnels.iter().find(|item| {
                    item.remote_port == entry.port
                        && (item.remote_host == "127.0.0.1" || item.remote_host == entry.host)
                });
                let port_num = entry.port;
                let remote_host = (entry.host == "::1").then(|| "::1".to_owned());
                let open_action = Rc::clone(&on_action);
                let mut chip = row()
                    .px(px(8.))
                    .py(px(4.))
                    .gap(px(6.))
                    .rounded(px(6.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(t.ui - 1.))
                    .child(
                        div()
                            .font_family(SharedString::from(code_family.to_owned()))
                            .text_color(t.c("shell-ink"))
                            .child(entry.display_port()),
                    )
                    .when_some(entry.process.as_ref(), |el, proc_name| {
                        el.child(
                            div()
                                .max_w(px(152.))
                                .truncate()
                                .text_color(t.c("shell-muted"))
                                .child(proc_name.clone()),
                        )
                    });
                if let Some(tunnel) = matched {
                    chip = chip.child(
                        div()
                            .font_family(SharedString::from(code_family.to_owned()))
                            .text_color(t.c("success"))
                            .child(format!("→ :{}", tunnel.local_port)),
                    );
                } else {
                    chip = chip.child(
                        div()
                            .id(("remote-port-forward-chip", idx))
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .text_size(px(t.ui - 1.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("control-on"))
                            .when(!busy, |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .on_click(cx.listener(move |app, _, win, cx| {
                                        open_action(
                                            app,
                                            RemoteTunnelAction::OpenPort {
                                                remote_port: port_num,
                                                remote_host: remote_host.clone(),
                                            },
                                            win,
                                            cx,
                                        )
                                    }))
                            })
                            .when(busy, |el| el.opacity(0.5))
                            .child(t.setting("remote.tunnels.client.forward")),
                    );
                }
                chips = chips.child(chip);
            }
            discovery_body = discovery_body.child(chips);
        }

        // 2. Custom target port / host:port input + Forward port submit button.
        let submit_action = Rc::clone(&on_action);
        let mut custom_row = row().flex_wrap().gap(px(8.)).w_full();
        if let Some(inp) = state.custom_input.as_ref() {
            custom_row = custom_row.child(
                row()
                    .w(px(220.))
                    .max_w_full()
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(px(7.))
                    .bg(t.c("shell-card"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(
                        Input::new(inp)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .px_0()
                            .py_0()
                            .w_full()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-ink")),
                    ),
            );
        }
        let has_input = !state.custom_input_value(cx).trim().is_empty();
        custom_row = custom_row.child(
            secondary_btn(
                t,
                "remote-tunnel-open-custom",
                t.setting("remote.tunnels.client.open"),
                None,
                cx,
                move |app, win, cx| submit_action(app, RemoteTunnelAction::SubmitCustom, win, cx),
            )
            .when(busy || !has_input, |el| el.opacity(0.5).cursor_default()),
        );
        discovery_body = discovery_body.child(custom_row);

        // 3. Active desktop client tunnels list (Copy URL / Open in browser / Close tunnel).
        if !snapshot.client_tunnels.is_empty() {
            let mut list = col().w_full().gap(px(6.));
            for (idx, tunnel) in snapshot.client_tunnels.iter().enumerate() {
                let local_url = tunnel.local_url();
                let copy_url = local_url.clone();
                let open_url = local_url.clone();
                let tunnel_id = tunnel.id.clone();
                let copy_action = Rc::clone(&on_action);
                let close_action = Rc::clone(&on_action);

                let endpoints = row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(div().size(px(7.)).rounded(px(999.)).bg(t.c("success")))
                    .child(
                        div()
                            .font_family(SharedString::from(code_family.to_owned()))
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-ink"))
                            .child(tunnel.local_endpoint()),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child("→"),
                    )
                    .child(
                        div()
                            .font_family(SharedString::from(code_family.to_owned()))
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-ink"))
                            .child(tunnel.remote_endpoint()),
                    );

                let actions = row()
                    .gap(px(4.))
                    .child(
                        row()
                            .id(("remote-tunnel-copy", idx))
                            .p(px(5.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .aria_label(t.setting("remote.tunnels.client.copyUrl"))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |app, _, win, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_url.clone()));
                                copy_action(
                                    app,
                                    RemoteTunnelAction::CopiedUrl(copy_url.clone()),
                                    win,
                                    cx,
                                );
                            }))
                            .child(icon("Copy01Icon", 13.5, t.c("shell-muted"))),
                    )
                    .child(
                        row()
                            .id(("remote-tunnel-browser", idx))
                            .p(px(5.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .aria_label(t.setting("remote.tunnels.client.openBrowser"))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(move |_, _, cx| cx.open_url(&open_url))
                            .child(icon("LinkSquare02Icon", 13.5, t.c("shell-muted"))),
                    )
                    .child(
                        row()
                            .id(("remote-tunnel-close", idx))
                            .p(px(5.))
                            .rounded(px(6.))
                            .aria_label(t.setting("remote.tunnels.client.close"))
                            .when(!busy, |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .on_click(cx.listener(move |app, _, win, cx| {
                                        close_action(
                                            app,
                                            RemoteTunnelAction::CloseTunnel(tunnel_id.clone()),
                                            win,
                                            cx,
                                        )
                                    }))
                            })
                            .when(busy, |el| el.opacity(0.5))
                            .child(icon("Cancel01Icon", 13.5, t.c("shell-muted"))),
                    );

                list = list.child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("shell-card"))
                        .child(endpoints)
                        .child(actions),
                );
            }
            discovery_body = discovery_body.child(list);
        }

        tunnels_card = tunnels_card.child(setting_block_row(
            t,
            ("remote-host-forwards-discovery", rows, false),
            (
                t.setting("remote.tunnels.discovery.name"),
                Some(t.setting("remote.tunnels.discovery.description")),
            ),
            Some(refresh_btn.into_any_element()),
            discovery_body,
        ));
    }

    if let Some(notice) = state.notice.as_ref() {
        let dismiss_notice = Rc::clone(&on_action);
        tunnels_card = tunnels_card.child(
            row()
                .mx(px(16.))
                .mb(px(12.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(7.))
                .justify_between()
                .gap(px(8.))
                .bg(t.c("success-tint"))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("success"))
                .child(SharedString::from(notice.message(t)))
                .child(ghost_btn(
                    t,
                    "remote-tunnels-dismiss-notice",
                    t.tr("Dismiss", "关闭"),
                    cx,
                    move |app, win, cx| {
                        dismiss_notice(app, RemoteTunnelAction::DismissNotice, win, cx)
                    },
                )),
        );
    }

    if let Some(err) = state.error.as_ref() {
        let dismiss_err = Rc::clone(&on_action);
        tunnels_card = tunnels_card.child(
            row()
                .mx(px(16.))
                .mb(px(12.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(7.))
                .justify_between()
                .gap(px(8.))
                .border_1()
                .border_color(t.c("danger"))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("danger"))
                .child(SharedString::from(err.message(t)))
                .child(ghost_btn(
                    t,
                    "remote-tunnels-dismiss-err",
                    t.tr("Dismiss", "关闭"),
                    cx,
                    move |app, win, cx| dismiss_err(app, RemoteTunnelAction::DismissError, win, cx),
                )),
        );
    }

    section = section.child(tunnels_card);
    section
}

impl Workbench {
    pub(crate) fn receive_tunnels(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        if id == 0 && self.live_hosts.incoming.tunnels.receive(token, result) {
            cx.notify();
        }
    }

    pub(crate) fn ensure_remote_tunnels(
        &mut self,
        host_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        self.live_hosts
            .incoming
            .tunnels
            .ensure_custom_input(t, window, cx, |app, win, cx| {
                app.handle_remote_tunnel_action(RemoteTunnelAction::SubmitCustom, win, cx);
            });
        let changed = self.live_hosts.snapshot.as_ref().is_some_and(|snap| {
            self.live_hosts
                .incoming
                .tunnels
                .sync_host(host_id, &snap.hosts)
        });
        if (changed || self.live_hosts.incoming.tunnels.needs_load())
            && let Some(payload) = self.live_hosts.incoming.tunnels.status_payload()
            && let Some(token) = self.send_service("tunnels", 0, payload, cx)
        {
            self.live_hosts
                .incoming
                .tunnels
                .begin_request(token, PendingTunnelOp::Status);
        }
    }

    pub(crate) fn handle_remote_tunnel_action(
        &mut self,
        action: RemoteTunnelAction,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (payload, op) = match action {
            RemoteTunnelAction::Refresh => (
                self.live_hosts.incoming.tunnels.refresh_ports_payload(),
                PendingTunnelOp::RefreshPorts,
            ),
            RemoteTunnelAction::OpenPort {
                remote_port,
                remote_host,
            } => (
                self.live_hosts
                    .incoming
                    .tunnels
                    .open_port_payload(remote_port, remote_host.as_deref()),
                PendingTunnelOp::OpenTunnel,
            ),
            RemoteTunnelAction::SubmitCustom => {
                let raw = self.live_hosts.incoming.tunnels.custom_input_value(cx);
                match self.live_hosts.incoming.tunnels.open_custom_payload(&raw) {
                    Ok(payload) => (payload, PendingTunnelOp::OpenTunnel),
                    Err(err) => {
                        self.live_hosts.incoming.tunnels.record_error(err);
                        cx.notify();
                        return;
                    }
                }
            }
            RemoteTunnelAction::CloseTunnel(tunnel_id) => (
                self.live_hosts
                    .incoming
                    .tunnels
                    .close_tunnel_payload(&tunnel_id),
                PendingTunnelOp::CloseTunnel,
            ),
            RemoteTunnelAction::SetToggle { field, value } => (
                self.live_hosts
                    .incoming
                    .tunnels
                    .set_toggle_payload(field, value),
                PendingTunnelOp::SetToggle,
            ),
            RemoteTunnelAction::DisconnectAll => (
                self.live_hosts.incoming.tunnels.disconnect_all_payload(),
                PendingTunnelOp::DisconnectAll,
            ),
            RemoteTunnelAction::CopiedUrl(url) => {
                self.live_hosts.incoming.tunnels.record_copied(url);
                cx.notify();
                return;
            }
            RemoteTunnelAction::DismissError => {
                if self.live_hosts.incoming.tunnels.dismiss_error() {
                    cx.notify();
                }
                return;
            }
            RemoteTunnelAction::DismissNotice => {
                if self.live_hosts.incoming.tunnels.dismiss_notice() {
                    cx.notify();
                }
                return;
            }
        };

        let Some(payload) = payload else {
            return;
        };
        if let Some(token) = self.send_service("tunnels", 0, payload, cx) {
            self.live_hosts.incoming.tunnels.begin_request(token, op);
        } else {
            self.live_hosts
                .incoming
                .tunnels
                .record_error(TunnelError::Code("request_failed".to_owned()));
        }
        cx.notify();
    }

    pub(crate) fn render_scoped_remote_tunnels(
        &mut self,
        host_id: &str,
        host_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.ensure_remote_tunnels(host_id, window, cx);
        let t = self.theme;
        let rows = self.settings.row_state();
        let code_family = self.settings.code_family();
        render_remote_tunnels_section(
            t,
            rows,
            host_name,
            code_family,
            &self.live_hosts.incoming.tunnels,
            cx,
            Rc::new(|app, action, win, cx| app.handle_remote_tunnel_action(action, win, cx)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_host(id: &str, online: bool, generation: Option<u64>) -> HostItem {
        serde_json::from_value(json!({
            "id": id,
            "name": "Dev Box",
            "platform": "linux",
            "online": online,
            "state": if online { "online" } else { "offline" },
            "generation": generation,
        }))
        .expect("valid host item")
    }

    fn sample_snapshot(
        host_id: &str,
        generation: u64,
        remote_data_control: bool,
        allow_user_forwards: bool,
        allow_lan_forwards: bool,
    ) -> Value {
        json!({
            "hostId": host_id,
            "generation": generation,
            "remoteDataControl": remote_data_control,
            "allowUserForwards": allow_user_forwards,
            "allowLanForwards": allow_lan_forwards,
            "activeForwards": [
                {
                    "id": "af-1",
                    "deviceId": "dev-1",
                    "deviceName": "Phone",
                    "host": "127.0.0.1",
                    "port": 3000,
                    "via": "direct",
                    "openedAt": 1_700_000_000_000_u64
                }
            ],
            "ports": [
                { "port": 3000, "host": "127.0.0.1", "process": "vite" },
                { "port": 5173, "host": "::1", "process": "node" }
            ],
            "clientTunnels": [
                {
                    "id": "ct-1",
                    "hostId": host_id,
                    "localHost": "127.0.0.1",
                    "localPort": 45123,
                    "remoteHost": "127.0.0.1",
                    "remotePort": 3000
                }
            ]
        })
    }

    #[test]
    fn parse_custom_forward_target_enforces_loopback_and_lan_policy() {
        assert_eq!(
            parse_custom_forward_target("3000", false),
            Some(CustomForwardTarget {
                remote_host: None,
                remote_port: 3000,
            })
        );
        assert_eq!(
            parse_custom_forward_target("127.0.0.1:8080", false),
            Some(CustomForwardTarget {
                remote_host: Some("127.0.0.1".to_owned()),
                remote_port: 8080,
            })
        );
        assert_eq!(
            parse_custom_forward_target("localhost:9000", false),
            Some(CustomForwardTarget {
                remote_host: Some("127.0.0.1".to_owned()),
                remote_port: 9000,
            })
        );
        assert_eq!(
            parse_custom_forward_target("[::1]:5173", false),
            Some(CustomForwardTarget {
                remote_host: Some("::1".to_owned()),
                remote_port: 5173,
            })
        );

        // Non-loopback LAN addresses are rejected unless allow_lan is true.
        assert_eq!(
            parse_custom_forward_target("192.168.1.50:8080", false),
            None
        );
        assert_eq!(parse_custom_forward_target("db.internal:5432", false), None);
        assert_eq!(
            parse_custom_forward_target("192.168.1.50:8080", true),
            Some(CustomForwardTarget {
                remote_host: Some("192.168.1.50".to_owned()),
                remote_port: 8080,
            })
        );
        assert_eq!(
            parse_custom_forward_target("[fd00::1]:8443", true),
            Some(CustomForwardTarget {
                remote_host: Some("fd00::1".to_owned()),
                remote_port: 8443,
            })
        );

        // Invalid ports and malformed targets fail closed.
        for bad in [
            "",
            "   ",
            "0",
            "65536",
            "abc",
            ":3000",
            "127.0.0.1:0",
            "127.0.0.1:70000",
            "bad host:3000",
            "127.0.0.1:3000\n",
        ] {
            assert_eq!(
                parse_custom_forward_target(bad, true),
                None,
                "expected {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn group_active_forwards_merges_and_deduplicates_endpoints() {
        let entries = vec![
            RemoteActiveForward {
                id: "1".into(),
                device_id: "d1".into(),
                device_name: "Phone".into(),
                host: "127.0.0.1".into(),
                port: 3000,
                via: "direct".into(),
                opened_at: None,
            },
            RemoteActiveForward {
                id: "2".into(),
                device_id: "d1".into(),
                device_name: "Phone".into(),
                host: "127.0.0.1".into(),
                port: 3000,
                via: "direct".into(),
                opened_at: None,
            },
            RemoteActiveForward {
                id: "3".into(),
                device_id: "d1".into(),
                device_name: "Phone".into(),
                host: "192.168.1.20".into(),
                port: 5432,
                via: "direct".into(),
                opened_at: None,
            },
            RemoteActiveForward {
                id: "4".into(),
                device_id: "d2".into(),
                device_name: "Laptop".into(),
                host: "::1".into(),
                port: 8000,
                via: "relay".into(),
                opened_at: None,
            },
        ];
        let groups = group_active_forwards(&entries);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].device_id, "d1");
        assert_eq!(groups[0].endpoints, vec![":3000", "192.168.1.20:5432"]);
        assert_eq!(groups[1].device_id, "d2");
        assert_eq!(groups[1].endpoints, vec![":8000"]);
    }

    #[test]
    fn state_fences_generations_tokens_and_payload_permissions() {
        let mut state = ClientTunnelsState::default();
        let hosts = vec![sample_host("host-a", true, Some(4))];
        assert!(state.sync_host("host-a", &hosts));
        assert!(state.needs_load());

        // Receive ignores mismatched token and rejects mismatched generation.
        state.begin_request(10, PendingTunnelOp::Status);
        assert!(!state.receive(99, Ok(sample_snapshot("host-a", 4, true, true, false))));
        assert!(state.pending(10));

        assert!(state.receive(10, Ok(sample_snapshot("host-a", 3, true, true, false))));
        assert!(state.snapshot.is_none());
        assert_eq!(
            state.error,
            Some(TunnelError::Code("session_closed".to_owned()))
        );

        // Matching snapshot populates state and enables payloads.
        state.begin_request(11, PendingTunnelOp::Status);
        assert!(state.receive(11, Ok(sample_snapshot("host-a", 4, true, true, false))));
        assert!(state.error.is_none());
        let snap = state.snapshot.as_ref().expect("snapshot loaded");
        assert_eq!(snap.ports[1].display_port(), "[::1]:5173");
        assert_eq!(snap.client_tunnels[0].local_url(), "http://127.0.0.1:45123");

        // Custom LAN target fails closed while allow_lan_forwards is false.
        assert_eq!(
            state.open_custom_payload("192.168.1.10:8080"),
            Err(TunnelError::InvalidTarget { allow_lan: false })
        );
        let open_payload = state
            .open_custom_payload("3000")
            .expect("valid loopback port")
            .expect("payload built");
        assert_eq!(open_payload["op"], "openTunnel");
        assert_eq!(open_payload["remotePort"], 3000);
        assert_eq!(open_payload["generation"], 4);

        // Close tunnel requires an owned tunnel ID in the current snapshot.
        assert!(state.close_tunnel_payload("unknown-id").is_none());
        let close_payload = state
            .close_tunnel_payload("ct-1")
            .expect("owned tunnel close payload");
        assert_eq!(close_payload["op"], "closeTunnel");
        assert_eq!(close_payload["tunnelId"], "ct-1");

        // Toggle & disconnectAll require remote_data_control == true.
        assert!(state.set_toggle_payload("allowLanForwards", true).is_some());
        assert!(state.set_toggle_payload("unknownField", true).is_none());
        let disc = state
            .disconnect_all_payload()
            .expect("disconnectAll payload");
        assert_eq!(disc["confirmed"], true);

        // Wrapped openTunnel reply sets notice and schedules input clear.
        state.begin_request(12, PendingTunnelOp::OpenTunnel);
        assert!(state.receive(
            12,
            Ok(json!({
                "snapshot": sample_snapshot("host-a", 4, true, true, false),
                "opened": {
                    "id": "ct-2",
                    "hostId": "host-a",
                    "localHost": "127.0.0.1",
                    "localPort": 45124,
                    "remoteHost": "127.0.0.1",
                    "remotePort": 5173
                }
            }))
        ));
        assert_eq!(
            state.notice,
            Some(TunnelNotice::Opened {
                local: "127.0.0.1:45124".to_owned(),
                remote: "127.0.0.1:5173".to_owned(),
            })
        );
        assert!(state.pending_clear_input);

        // Generation bump invalidates cached snapshot and forces reload.
        let hosts_reconnected = vec![sample_host("host-a", true, Some(5))];
        assert!(state.sync_host("host-a", &hosts_reconnected));
        assert!(state.snapshot.is_none());
        assert_eq!(state.generation, Some(5));

        // Legacy host without remote_data_control blocks toggles and disconnectAll.
        state.begin_request(13, PendingTunnelOp::Status);
        assert!(state.receive(13, Ok(sample_snapshot("host-a", 5, false, true, false))));
        assert!(
            state
                .set_toggle_payload("allowUserForwards", false)
                .is_none()
        );
        assert!(state.disconnect_all_payload().is_none());
        assert!(state.open_port_payload(3000, None).is_some());
    }

    #[test]
    fn local_url_brackets_ipv6_loopback() {
        let tunnel = ClientForwardTunnel {
            id: "t1".into(),
            host_id: "h1".into(),
            local_host: "::1".into(),
            local_port: 40000,
            remote_host: "::1".into(),
            remote_port: 3000,
            created_at: None,
        };
        assert_eq!(tunnel.local_url(), "http://[::1]:40000");
        assert_eq!(tunnel.remote_endpoint(), "[::1]:3000");
    }
}
