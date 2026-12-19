//! Opt-in local direct hosting & inbound invitation state (`service = "hosting"`).
//! Off by default on every launch; starts only after explicit user confirmation (`confirmed: true`).
//! Direct-only (no relay, no auto-approval, no reverse/terminal/host-admin RPC).
//! Invite links are fetched only on explicit copy click, written once to the system clipboard,
//! and never stored in `State`, logs, or UI.
mod view;

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{AppContext as _, ClipboardItem, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use super::validate_pairing_link;
use crate::{Workbench, ui::Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum HostState {
    Off,
    Listening,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FailReason {
    PortInUse,
    NotPermitted,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PairedDevice {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) platform: String,
    #[serde(default)]
    pub(crate) online: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum InviteState {
    Waiting,
    Confirm,
    Added,
    Void,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IncomingPairing {
    pub(crate) code_id: u64,
    pub(crate) state: InviteState,
    #[serde(default)]
    pub(crate) expires_at: Option<i64>,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) platform: Option<String>,
    #[serde(default)]
    pub(crate) code: Option<String>,
    #[serde(default)]
    pub(crate) reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    pub(crate) revision: u64,
    pub(crate) state: HostState,
    #[serde(default)]
    pub(crate) port: Option<u16>,
    #[serde(default)]
    pub(crate) reason: Option<FailReason>,
    #[serde(default)]
    pub(crate) plain_text_key: bool,
    #[serde(default)]
    pub(crate) addresses: Vec<String>,
    #[serde(default)]
    pub(crate) devices: Vec<PairedDevice>,
    #[serde(default)]
    pub(crate) pairing: Option<IncomingPairing>,
}

impl Snapshot {
    pub(crate) fn device(&self, device_id: &str) -> Option<&PairedDevice> {
        self.devices.iter().find(|d| d.id == device_id)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CopyLinkReply {
    code_id: u64,
    link: String,
    expires_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingRevoke {
    pub(crate) device_id: String,
    pub(crate) device_name: String,
    pub(crate) revision: u64,
}

impl PendingRevoke {
    pub(crate) fn still_valid_for(&self, snapshot: &Snapshot) -> bool {
        snapshot.revision == self.revision && snapshot.device(&self.device_id).is_some()
    }

    pub(crate) fn payload(&self) -> Value {
        json!({
            "action": "revoke",
            "deviceId": self.device_id,
            "confirmed": true,
            "revision": self.revision,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActionNotice {
    ListeningStarted,
    ListeningStopped,
    InviteCopied,
    DeviceApproved(String),
    DeviceRejected(String),
    DeviceRevoked(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingKind {
    Load,
    Mutation(Option<ActionNotice>),
    Copy { code_id: u64 },
}

struct Pending {
    id: usize,
    token: u32,
    kind: PendingKind,
}

enum ReceiveOutcome {
    Ignored,
    Updated,
    WriteClipboard(String),
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) snapshot: Option<Snapshot>,
    pending: Option<Pending>,
    pub(crate) failed: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) last_notice: Option<ActionNotice>,
    pub(crate) confirm_start: bool,
    pub(crate) port_error: bool,
    pub(crate) confirm_revoke: Option<PendingRevoke>,
    pub(crate) port_input: Option<Entity<InputState>>,
    inputs_locale_zh: Option<bool>,
    subscriptions: Vec<Subscription>,
}

impl State {
    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn is_mutating(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| !matches!(p.kind, PendingKind::Load))
    }

    pub(crate) fn needs_load(&self) -> bool {
        self.pending.is_none() && self.snapshot.is_none() && !self.failed
    }

    fn receive(
        &mut self,
        id: usize,
        token: u32,
        now_ms: i64,
        result: Result<Value, String>,
    ) -> ReceiveOutcome {
        let pending_kind = if token == 0 {
            if id != 0 || (self.snapshot.is_none() && self.pending.is_none()) {
                return ReceiveOutcome::Ignored;
            }
            None
        } else {
            let Some(pending) = self.pending.take_if(|p| p.token == token && p.id == id) else {
                return ReceiveOutcome::Ignored;
            };
            Some(pending.kind)
        };

        if let Some(PendingKind::Copy { code_id }) = pending_kind {
            return match result {
                Ok(data) => match serde_json::from_value::<CopyLinkReply>(data) {
                    Ok(reply) if reply.code_id == code_id => {
                        if reply.expires_at <= now_ms {
                            self.record_error("invite_expired".to_owned());
                            ReceiveOutcome::Updated
                        } else if validate_pairing_link(&reply.link).is_err() {
                            self.record_error("request_failed".to_owned());
                            ReceiveOutcome::Updated
                        } else {
                            self.last_error = None;
                            self.last_notice = Some(ActionNotice::InviteCopied);
                            ReceiveOutcome::WriteClipboard(reply.link)
                        }
                    }
                    _ => {
                        self.record_error("request_failed".to_owned());
                        ReceiveOutcome::Updated
                    }
                },
                Err(code) => {
                    self.record_error(code);
                    ReceiveOutcome::Updated
                }
            };
        }

        let completed_notice = match pending_kind {
            Some(PendingKind::Mutation(notice)) => notice,
            _ => None,
        };

        let snapshot = match result {
            Ok(data) => match serde_json::from_value::<Snapshot>(data) {
                Ok(snapshot) if snapshot.revision > 0 => snapshot,
                _ => {
                    self.record_error("request_failed".to_owned());
                    return ReceiveOutcome::Updated;
                }
            },
            Err(code) => {
                self.record_error(code);
                return ReceiveOutcome::Updated;
            }
        };

        if self
            .snapshot
            .as_ref()
            .is_some_and(|current| snapshot.revision <= current.revision)
        {
            return if token == 0 {
                ReceiveOutcome::Ignored
            } else {
                ReceiveOutcome::Updated
            };
        }

        self.apply_snapshot(snapshot, completed_notice);
        ReceiveOutcome::Updated
    }

    fn record_error(&mut self, code: String) {
        if matches!(
            code.as_str(),
            "conflict" | "not_found" | "operation_restricted"
        ) {
            self.confirm_revoke = None;
        }
        self.last_notice = None;
        self.last_error = Some(code);
        if self.snapshot.is_none() {
            self.failed = true;
        }
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot, notice: Option<ActionNotice>) {
        if snapshot.state == HostState::Listening {
            self.confirm_start = false;
            self.port_error = false;
        }
        if let Some(confirm) = &self.confirm_revoke
            && !confirm.still_valid_for(&snapshot)
        {
            self.confirm_revoke = None;
        }
        let effective_notice = if snapshot.state == HostState::Failed
            && matches!(notice, Some(ActionNotice::ListeningStarted))
        {
            None
        } else {
            notice
        };
        self.snapshot = Some(snapshot);
        self.failed = false;
        self.last_error = None;
        if effective_notice.is_some() {
            self.last_notice = effective_notice;
        }
    }
}

pub(crate) fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

pub(crate) fn parse_optional_port(raw: &str) -> Result<Option<u16>, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    match trimmed.parse::<u16>() {
        Ok(port) if port >= 1 => Ok(Some(port)),
        _ => Err(()),
    }
}

pub(crate) fn start_payload(port: Option<u16>) -> Value {
    match port {
        Some(p) => json!({ "action": "start", "confirmed": true, "port": p }),
        None => json!({ "action": "start", "confirmed": true }),
    }
}

pub(crate) fn fail_reason_message(t: Theme, reason: FailReason, port: Option<u16>) -> String {
    match reason {
        FailReason::PortInUse => {
            if let Some(p) = port {
                if t.zh {
                    format!("端口 {p} 已被占用，无法开启直连监听。请更换端口后重试。")
                } else {
                    format!(
                        "Port {p} is already in use. Choose another port and retry to enable direct hosting."
                    )
                }
            } else {
                t.tr(
                    "The selected port is already in use. Choose another port and retry.",
                    "所选端口已被占用，请更换端口后重试。",
                )
                .to_owned()
            }
        }
        FailReason::NotPermitted => t
            .tr(
                "This system did not allow listening on the requested port. Pick a higher port (above 1024) or check firewall permissions.",
                "系统拒绝监听该端口，请换用高位端口（1024 以上）或检查防火墙权限后重试。",
            )
            .to_owned(),
        FailReason::Other => t
            .tr(
                "Could not start the local direct listener. Remote devices cannot connect to this computer right now.",
                "未能启动本机直连监听，其他设备当前无法连接这台电脑。",
            )
            .to_owned(),
    }
}

pub(crate) fn void_reason_message(t: Theme, reason: Option<&str>) -> &'static str {
    match reason {
        Some("expired") => t.tr(
            "This invite expired. Create a new invite when you are ready to pair another device.",
            "此邀请已过期。需要配对新设备时可重新生成邀请。",
        ),
        Some("attempts") => t.tr(
            "This invite was invalidated after too many failed attempts. Create a new invite.",
            "因失败尝试次数过多，此邀请已失效，请重新生成邀请。",
        ),
        Some("rejected") => t.tr(
            "You rejected the pairing request. Create a new invite to try again.",
            "已拒绝本次配对请求。如需重试请重新生成邀请。",
        ),
        Some("closed") => t.tr("This invite was cancelled.", "已取消本次邀请。"),
        Some("replaced") => t.tr(
            "This invite was replaced by a newer one.",
            "此邀请已被新邀请替换。",
        ),
        Some("stopped") => t.tr(
            "Direct hosting stopped, so this invite is no longer active.",
            "本机直连监听已停止，原邀请已失效。",
        ),
        _ => t.tr(
            "This invite is no longer active. Create a new invite to pair a device.",
            "此邀请已失效，请重新生成邀请。",
        ),
    }
}

pub(crate) fn safe_error_message(t: Theme, code: &str) -> &'static str {
    match code {
        "invite_expired" => t.tr(
            "That invite already expired before copying. Create a new invite.",
            "该邀请在复制前已过期，请重新生成邀请。",
        ),
        "conflict" => t.tr(
            "Local hosting state changed before your action completed. Refresh and try again.",
            "本机托管状态在操作完成前已变化，请刷新核对后再试。",
        ),
        "not_found" => t.tr(
            "That invite or paired device is no longer active. Refresh to update.",
            "该邀请或已配对设备已不存在，请刷新查看最新状态。",
        ),
        "session_busy" => t.tr(
            "Another hosting action is already in progress. Please wait a moment.",
            "另一项本机托管操作正在进行中，请稍候。",
        ),
        "invalid_request" | "unexpected_field" => t.tr(
            "The hosting request could not be validated. Check the port and try again.",
            "请求校验未通过，请检查端口输入后重试。",
        ),
        "operation_restricted" | "unsupported_op" | "agent_unavailable" => t.tr(
            "Local direct hosting is unavailable in this session.",
            "当前会话不可用本机直连托管功能。",
        ),
        "host_start_failed" => t.tr(
            "Could not load this computer’s device identity key for direct hosting.",
            "无法加载本机身份密钥，未能启动直连托管。",
        ),
        _ => t.tr(
            "Could not complete the local hosting request.",
            "无法完成该本机直连托管请求。",
        ),
    }
}

pub(crate) fn device_platform_label(platform: &str) -> &str {
    match platform {
        "ios" => "iOS",
        "android" => "Android",
        other => super::platform_label(other),
    }
}

pub(crate) fn device_platform_icon(platform: &str) -> &'static str {
    match platform {
        "ios" | "android" => "SmartPhone01Icon",
        other => super::platform_icon(other),
    }
}

pub(crate) fn format_invite_expiry(t: Theme, expires_at_ms: Option<i64>, now_ms: i64) -> String {
    let Some(expires_at) = expires_at_ms else {
        return t.tr("Active invite", "邀请有效").to_owned();
    };
    let rem_ms = expires_at.saturating_sub(now_ms);
    if rem_ms <= 0 {
        return t.tr("Expired", "已过期").to_owned();
    }
    let secs = rem_ms.saturating_add(999) / 1000;
    let mins = secs / 60;
    let rem_secs = secs % 60;
    if mins > 0 {
        if t.zh {
            format!("约剩余 {mins} 分 {rem_secs:02} 秒")
        } else {
            format!("{mins}m {rem_secs:02}s left")
        }
    } else if t.zh {
        format!("约剩余 {rem_secs} 秒")
    } else {
        format!("{rem_secs}s left")
    }
}

impl Workbench {
    pub(crate) fn load_live_hosting(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.needs_load() && self.services_ready() {
            self.request_hosting(json!({ "action": "status" }), PendingKind::Load, cx);
        }
    }

    pub(crate) fn refresh_live_hosting(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        self.live_hosts.incoming.confirm_revoke = None;
        self.live_hosts.incoming.last_notice = None;
        self.request_hosting(json!({ "action": "status" }), PendingKind::Load, cx);
    }

    pub(crate) fn ensure_live_hosting_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let ph = t.tr("Optional port (default)", "选填端口（默认）");
        if self.live_hosts.incoming.inputs_locale_zh != Some(t.zh) {
            self.live_hosts.incoming.inputs_locale_zh = Some(t.zh);
            if let Some(ent) = &self.live_hosts.incoming.port_input {
                ent.update(cx, |s, cx| s.set_placeholder(ph, window, cx));
            }
        }
        if self.live_hosts.incoming.port_input.is_none() {
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
            let sub = cx.subscribe_in(
                &ent,
                window,
                |this, state, event: &InputEvent, _window, cx| match event {
                    InputEvent::Change => {
                        if this.live_hosts.incoming.port_error {
                            this.live_hosts.incoming.port_error = false;
                            cx.notify();
                        }
                    }
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        this.confirm_start_live_hosting(cx);
                    }
                    _ => {}
                },
            );
            self.live_hosts.incoming.subscriptions.push(sub);
            self.live_hosts.incoming.port_input = Some(ent);
        }
    }

    pub(crate) fn open_start_live_hosting_confirm(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        self.live_hosts.incoming.confirm_start = true;
        self.live_hosts.incoming.confirm_revoke = None;
        self.live_hosts.incoming.port_error = false;
        self.live_hosts.incoming.last_error = None;
        cx.notify();
    }

    pub(crate) fn cancel_start_live_hosting(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.confirm_start {
            self.live_hosts.incoming.confirm_start = false;
            self.live_hosts.incoming.port_error = false;
            cx.notify();
        }
    }

    pub(crate) fn confirm_start_live_hosting(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.is_busy() || !self.live_hosts.incoming.confirm_start {
            return;
        }
        if self
            .live_hosts
            .incoming
            .port_input
            .as_ref()
            .is_some_and(|ent| ent.read(cx).is_composing())
        {
            return;
        }
        let raw_port = self
            .live_hosts
            .incoming
            .port_input
            .as_ref()
            .map_or_else(String::new, |ent| ent.read(cx).value().to_string());
        let Ok(port) = parse_optional_port(&raw_port) else {
            self.live_hosts.incoming.port_error = true;
            cx.notify();
            return;
        };
        self.live_hosts.incoming.port_error = false;
        self.request_hosting(
            start_payload(port),
            PendingKind::Mutation(Some(ActionNotice::ListeningStarted)),
            cx,
        );
    }

    pub(crate) fn stop_live_hosting(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        self.live_hosts.incoming.confirm_start = false;
        self.live_hosts.incoming.confirm_revoke = None;
        self.request_hosting(
            json!({ "action": "stop" }),
            PendingKind::Mutation(Some(ActionNotice::ListeningStopped)),
            cx,
        );
    }

    pub(crate) fn create_live_hosting_invite(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        if !self
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .is_some_and(|s| s.state == HostState::Listening)
        {
            return;
        }
        self.live_hosts.incoming.confirm_revoke = None;
        self.request_hosting(
            json!({ "action": "invite" }),
            PendingKind::Mutation(None),
            cx,
        );
    }

    pub(crate) fn copy_live_hosting_invite(&mut self, code_id: u64, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        let active = self
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .and_then(|s| s.pairing.as_ref())
            .is_some_and(|p| p.code_id == code_id && p.state == InviteState::Waiting);
        if !active {
            return;
        }
        self.request_hosting(
            json!({ "action": "copy", "codeId": code_id }),
            PendingKind::Copy { code_id },
            cx,
        );
    }

    pub(crate) fn cancel_live_hosting_invite(&mut self, code_id: u64, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        let active = self
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .and_then(|s| s.pairing.as_ref())
            .is_some_and(|p| {
                p.code_id == code_id
                    && matches!(p.state, InviteState::Waiting | InviteState::Confirm)
            });
        if !active {
            return;
        }
        self.request_hosting(
            json!({ "action": "cancel", "codeId": code_id }),
            PendingKind::Mutation(None),
            cx,
        );
    }

    pub(crate) fn answer_live_hosting_invite(
        &mut self,
        code_id: u64,
        accept: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        let Some(device_name) = self
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .and_then(|s| s.pairing.as_ref())
            .filter(|p| p.code_id == code_id && p.state == InviteState::Confirm)
            .map(|p| {
                p.name
                    .clone()
                    .unwrap_or_else(|| self.theme.tr("device", "设备").to_owned())
            })
        else {
            return;
        };
        let notice = if accept {
            ActionNotice::DeviceApproved(device_name)
        } else {
            ActionNotice::DeviceRejected(device_name)
        };
        self.request_hosting(
            json!({ "action": "answer", "codeId": code_id, "accept": accept }),
            PendingKind::Mutation(Some(notice)),
            cx,
        );
    }

    pub(crate) fn stage_revoke_hosting_device(
        &mut self,
        device_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        let Some(snapshot) = self.live_hosts.incoming.snapshot.as_ref() else {
            return;
        };
        let Some(device) = snapshot.device(&device_id) else {
            return;
        };
        self.live_hosts.incoming.confirm_revoke = Some(PendingRevoke {
            device_id: device.id.clone(),
            device_name: device.name.clone(),
            revision: snapshot.revision,
        });
        self.live_hosts.incoming.confirm_start = false;
        self.live_hosts.incoming.last_error = None;
        self.live_hosts.incoming.last_notice = None;
        cx.notify();
    }

    pub(crate) fn cancel_revoke_hosting_device(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.confirm_revoke.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn confirm_revoke_hosting_device(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        let Some(confirm) = self.live_hosts.incoming.confirm_revoke.take() else {
            return;
        };
        let Some(snapshot) = self.live_hosts.incoming.snapshot.as_ref() else {
            self.live_hosts.incoming.last_error = Some("conflict".to_owned());
            cx.notify();
            return;
        };
        if !confirm.still_valid_for(snapshot) {
            self.live_hosts.incoming.last_error = Some("conflict".to_owned());
            cx.notify();
            return;
        }
        let notice = ActionNotice::DeviceRevoked(confirm.device_name.clone());
        self.request_hosting(confirm.payload(), PendingKind::Mutation(Some(notice)), cx);
    }

    pub(crate) fn dismiss_hosting_error(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.last_error.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn dismiss_hosting_notice(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.last_notice.take().is_some() {
            cx.notify();
        }
    }

    fn request_hosting(&mut self, data: Value, kind: PendingKind, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        // Hosting service is profile-scoped and always uses id = 0.
        if let Some(token) = self.send_service("hosting", 0, data, cx) {
            self.live_hosts.incoming.pending = Some(Pending { id: 0, token, kind });
            self.live_hosts.incoming.failed = false;
            self.live_hosts.incoming.last_error = None;
        } else {
            self.live_hosts
                .incoming
                .record_error("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn receive_hosting(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self
            .live_hosts
            .incoming
            .receive(id, token, now_unix_ms(), result)
        {
            ReceiveOutcome::Ignored => {}
            ReceiveOutcome::Updated => cx.notify(),
            ReceiveOutcome::WriteClipboard(link) => {
                // Write directly to clipboard once without persisting link anywhere in State or UI.
                cx.write_to_clipboard(ClipboardItem::new_string(link));
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot(revision: u64, state: &str) -> Value {
        json!({
            "revision": revision,
            "state": state,
            "port": 44123,
            "plainTextKey": false,
            "addresses": ["192.168.1.20:44123"],
            "devices": [
                {
                    "id": "dev-1",
                    "name": "Alice MacBook",
                    "platform": "darwin",
                    "online": true
                }
            ],
            "pairing": null
        })
    }

    #[test]
    fn start_and_revoke_payloads_enforce_explicit_confirmation_and_revision() {
        assert_eq!(
            start_payload(None),
            json!({ "action": "start", "confirmed": true })
        );
        assert_eq!(
            start_payload(Some(44123)),
            json!({ "action": "start", "confirmed": true, "port": 44123 })
        );
        assert_eq!(parse_optional_port(""), Ok(None));
        assert_eq!(parse_optional_port("44123"), Ok(Some(44123)));
        assert_eq!(parse_optional_port("0"), Err(()));
        assert_eq!(parse_optional_port("70000"), Err(()));

        let snap: Snapshot = serde_json::from_value(sample_snapshot(2, "listening")).unwrap();
        let confirm = PendingRevoke {
            device_id: "dev-1".to_owned(),
            device_name: "Alice MacBook".to_owned(),
            revision: 2,
        };
        assert!(confirm.still_valid_for(&snap));
        assert_eq!(
            confirm.payload(),
            json!({
                "action": "revoke",
                "deviceId": "dev-1",
                "confirmed": true,
                "revision": 2
            })
        );
        let newer: Snapshot = serde_json::from_value(sample_snapshot(3, "listening")).unwrap();
        assert!(!confirm.still_valid_for(&newer));
    }

    #[test]
    fn receive_handles_ordering_copy_expiry_and_stale_revoke() {
        let mut state = State {
            pending: Some(Pending {
                id: 0,
                token: 3,
                kind: PendingKind::Load,
            }),
            ..Default::default()
        };

        // Wrong token and non-zero id ignored.
        assert!(matches!(
            state.receive(0, 99, 1_000, Ok(sample_snapshot(1, "off"))),
            ReceiveOutcome::Ignored
        ));
        assert!(matches!(
            state.receive(1, 3, 1_000, Ok(sample_snapshot(1, "off"))),
            ReceiveOutcome::Ignored
        ));

        // Matching reply loads snapshot; older push is ignored.
        assert!(matches!(
            state.receive(0, 3, 1_000, Ok(sample_snapshot(2, "listening"))),
            ReceiveOutcome::Updated
        ));
        assert!(matches!(
            state.receive(0, 0, 1_000, Ok(sample_snapshot(1, "off"))),
            ReceiveOutcome::Ignored
        ));

        // Expired copy reply refuses clipboard write and reports invite_expired.
        state.pending = Some(Pending {
            id: 0,
            token: 4,
            kind: PendingKind::Copy { code_id: 7 },
        });
        assert!(matches!(
            state.receive(
                0,
                4,
                5_000,
                Ok(json!({ "codeId": 7, "link": "invalid", "expiresAt": 4_000 }))
            ),
            ReceiveOutcome::Updated
        ));
        assert_eq!(state.last_error.as_deref(), Some("invite_expired"));

        // Mismatched codeId or invalid link is rejected.
        state.pending = Some(Pending {
            id: 0,
            token: 5,
            kind: PendingKind::Copy { code_id: 7 },
        });
        assert!(matches!(
            state.receive(
                0,
                5,
                1_000,
                Ok(json!({ "codeId": 8, "link": "not-valid", "expiresAt": 9_000 }))
            ),
            ReceiveOutcome::Updated
        ));
        assert_eq!(state.last_error.as_deref(), Some("request_failed"));

        // Newer push invalidates stale revoke confirmation.
        state.confirm_revoke = Some(PendingRevoke {
            device_id: "dev-1".to_owned(),
            device_name: "Alice MacBook".to_owned(),
            revision: 2,
        });
        assert!(matches!(
            state.receive(0, 0, 1_000, Ok(sample_snapshot(3, "off"))),
            ReceiveOutcome::Updated
        ));
        assert!(state.confirm_revoke.is_none());
    }
}
