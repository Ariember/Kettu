//! Live access & SSH/device management state and host service bridge for GPUI `--live` mode.
//! Receives only whitelist-projected metadata for the user's visible sessions and requires
//! explicit single-target confirmation before dispatching revoke or stop actions.
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Workbench, ui::Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(crate) enum DevicePlatform {
    #[serde(rename = "ios-sim")]
    IosSim,
    #[serde(rename = "ios")]
    Ios,
    #[serde(rename = "android")]
    Android,
    #[serde(rename = "avd")]
    Avd,
}

impl DevicePlatform {
    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::IosSim => t.tr("iOS Simulator", "iOS 模拟器"),
            Self::Ios => "iOS",
            Self::Android => "Android",
            Self::Avd => t.tr("Android Emulator", "Android 模拟器"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AllowedDevice {
    pub(crate) id: String,
    pub(crate) platform: DevicePlatform,
    pub(crate) label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SshTier {
    Standard,
    Production,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SshLevel {
    Read,
    Exec,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SshLease {
    pub(crate) id: String,
    pub(crate) agent_name: String,
    #[serde(default)]
    pub(crate) server_aliases: Vec<String>,
    pub(crate) server_count: usize,
    #[serde(default)]
    pub(crate) group_label: Option<String>,
    pub(crate) tier: SshTier,
    pub(crate) level: SshLevel,
    #[serde(default)]
    pub(crate) expires_at: Option<i64>,
    #[serde(default)]
    pub(crate) is_current_session: bool,
    #[serde(default)]
    pub(crate) session_title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SshForward {
    pub(crate) id: String,
    pub(crate) server_alias: String,
    pub(crate) remote_host: String,
    pub(crate) remote_port: u16,
    pub(crate) local_host: String,
    pub(crate) local_port: u16,
    #[serde(default)]
    pub(crate) is_current_session: bool,
    #[serde(default)]
    pub(crate) session_title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub(crate) enum Section<T> {
    Ok { items: Vec<T> },
    Unavailable { error: String },
    Error { error: String },
}

impl<T> Section<T> {
    pub(crate) fn ok_items(&self) -> Option<&[T]> {
        match self {
            Self::Ok { items } => Some(items),
            Self::Unavailable { .. } | Self::Error { .. } => None,
        }
    }

    pub(crate) fn count(&self) -> Option<usize> {
        self.ok_items().map(<[T]>::len)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    pub(crate) revision: u64,
    #[serde(default)]
    pub(crate) active_session_bound: bool,
    #[serde(default)]
    pub(crate) active_session_title: Option<String>,
    #[serde(default)]
    pub(crate) remote_pairing_supported: bool,
    pub(crate) devices: Section<AllowedDevice>,
    pub(crate) leases: Section<SshLease>,
    pub(crate) forwards: Section<SshForward>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Mutation {
    ForgetDevice { device_id: String, revision: u64 },
    RevokeDevice { device_id: String, revision: u64 },
    RevokeLease { lease_id: String, revision: u64 },
    StopForward { forward_id: String, revision: u64 },
}

impl Mutation {
    pub(crate) fn payload(&self) -> Value {
        match self {
            Self::ForgetDevice {
                device_id,
                revision,
            } => json!({
                "action": "forgetDevice",
                "deviceId": device_id,
                "confirmed": true,
                "expectedRevision": revision,
            }),
            Self::RevokeDevice {
                device_id,
                revision,
            } => json!({
                "action": "revokeDevice",
                "deviceId": device_id,
                "confirmed": true,
                "expectedRevision": revision,
            }),
            Self::RevokeLease { lease_id, revision } => json!({
                "action": "revokeLease",
                "leaseId": lease_id,
                "confirmed": true,
                "expectedRevision": revision,
            }),
            Self::StopForward {
                forward_id,
                revision,
            } => json!({
                "action": "stopForward",
                "forwardId": forward_id,
                "confirmed": true,
                "expectedRevision": revision,
            }),
        }
    }

    pub(crate) fn still_valid_for(&self, snapshot: &Snapshot) -> bool {
        match self {
            Self::ForgetDevice {
                device_id,
                revision,
            } => {
                snapshot.revision == *revision
                    && snapshot
                        .devices
                        .ok_items()
                        .is_some_and(|items| items.iter().any(|d| d.id == *device_id))
            }
            Self::RevokeDevice { device_id, .. } => {
                snapshot.active_session_bound
                    && snapshot
                        .devices
                        .ok_items()
                        .is_some_and(|items| items.iter().any(|d| d.id == *device_id))
            }
            Self::RevokeLease { lease_id, .. } => snapshot
                .leases
                .ok_items()
                .is_some_and(|items| items.iter().any(|l| l.id == *lease_id)),
            Self::StopForward { forward_id, .. } => snapshot
                .forwards
                .ok_items()
                .is_some_and(|items| items.iter().any(|f| f.id == *forward_id)),
        }
    }

    fn notice(&self, snapshot: &Snapshot) -> ActionNotice {
        match self {
            Self::ForgetDevice { device_id, .. } => {
                let label = snapshot
                    .devices
                    .ok_items()
                    .and_then(|items| items.iter().find(|d| d.id == *device_id))
                    .map_or_else(|| device_id.clone(), |d| d.label.clone());
                ActionNotice::DeviceForgotten(label)
            }
            Self::RevokeDevice { device_id, .. } => {
                let label = snapshot
                    .devices
                    .ok_items()
                    .and_then(|items| items.iter().find(|d| d.id == *device_id))
                    .map_or_else(|| device_id.clone(), |d| d.label.clone());
                ActionNotice::DeviceRevoked(label)
            }
            Self::RevokeLease { lease_id, .. } => {
                let label = snapshot
                    .leases
                    .ok_items()
                    .and_then(|items| items.iter().find(|l| l.id == *lease_id))
                    .map_or_else(|| lease_id.clone(), format_lease_targets);
                ActionNotice::LeaseRevoked(label)
            }
            Self::StopForward { forward_id, .. } => {
                let label = snapshot
                    .forwards
                    .ok_items()
                    .and_then(|items| items.iter().find(|f| f.id == *forward_id))
                    .map_or_else(
                        || forward_id.clone(),
                        |f| {
                            format!(
                                "{} ({}:{} -> {}:{})",
                                f.server_alias,
                                f.remote_host,
                                f.remote_port,
                                f.local_host,
                                f.local_port
                            )
                        },
                    );
                ActionNotice::ForwardStopped(label)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActionNotice {
    DeviceForgotten(String),
    DeviceRevoked(String),
    LeaseRevoked(String),
    ForwardStopped(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingKind {
    Load,
    Mutation(ActionNotice),
}

struct Pending {
    id: usize,
    project: String,
    token: u32,
    kind: PendingKind,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) snapshot: Option<Snapshot>,
    bound_row: Option<usize>,
    bound_project: Option<String>,
    pending: Option<Pending>,
    pub(crate) failed: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) confirm: Option<Mutation>,
    pub(crate) last_notice: Option<ActionNotice>,
}

impl State {
    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn is_mutating(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| matches!(p.kind, PendingKind::Mutation(_)))
    }

    pub(crate) fn needs_load(&self) -> bool {
        self.pending.is_none() && self.snapshot.is_none() && !self.failed
    }

    fn sync_row(&mut self, active: usize, project: &str) {
        let switched = self.bound_row.is_some_and(|row| row != active)
            || self.bound_project.as_deref().is_some_and(|p| p != project);
        if switched {
            *self = Self::default();
        }
    }

    fn receive(
        &mut self,
        id: usize,
        token: u32,
        active: usize,
        project: Option<&str>,
        result: Result<Value, String>,
    ) -> bool {
        let completed_notice = if token == 0 {
            if id != 0
                || self.bound_row != Some(active)
                || (self.snapshot.is_none() && self.pending.is_none())
            {
                return false;
            }
            None
        } else {
            let Some(pending) = self.pending.take_if(|p| p.token == token && p.id == id) else {
                return false;
            };
            if id != active || project != Some(pending.project.as_str()) {
                // Active row or project changed while in flight: discard stale reply
                // and let the new view perform a fresh read. Never replay a write.
                *self = Self::default();
                return true;
            }
            match pending.kind {
                PendingKind::Load => None,
                PendingKind::Mutation(notice) => Some(notice),
            }
        };

        let snapshot = match result {
            Ok(data) => match serde_json::from_value::<Snapshot>(data) {
                Ok(snapshot) if snapshot.revision > 0 => snapshot,
                _ => {
                    self.record_error("request_failed".to_owned());
                    return true;
                }
            },
            Err(code) => {
                self.record_error(code);
                return true;
            }
        };

        if self
            .snapshot
            .as_ref()
            .is_some_and(|current| snapshot.revision <= current.revision)
        {
            return token != 0;
        }

        self.apply_snapshot(snapshot, completed_notice);
        true
    }

    fn record_error(&mut self, code: String) {
        if matches!(
            code.as_str(),
            "conflict" | "not_found" | "session_not_started"
        ) {
            self.confirm = None;
        }
        self.last_notice = None;
        self.last_error = Some(code);
        if self.snapshot.is_none() {
            self.failed = true;
        }
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot, notice: Option<ActionNotice>) {
        if let Some(confirm) = &self.confirm
            && !confirm.still_valid_for(&snapshot)
        {
            self.confirm = None;
        }
        self.snapshot = Some(snapshot);
        self.failed = false;
        self.last_error = None;
        if notice.is_some() {
            self.last_notice = notice;
        }
    }
}

pub(crate) fn format_lease_targets(lease: &SshLease) -> String {
    if lease.server_aliases.is_empty() {
        return format!("{} server(s)", lease.server_count);
    }
    let shown: Vec<&str> = lease
        .server_aliases
        .iter()
        .take(3)
        .map(String::as_str)
        .collect();
    let extra = lease.server_count.saturating_sub(shown.len());
    if extra > 0 {
        format!("{} +{extra}", shown.join(", "))
    } else {
        shown.join(", ")
    }
}

pub(crate) fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

pub(crate) fn format_expiry(t: Theme, expires_at_ms: Option<i64>, now_ms: i64) -> String {
    let Some(expires_at) = expires_at_ms else {
        return t.tr("Until session ends", "会话结束前有效").to_owned();
    };
    let remaining_ms = expires_at.saturating_sub(now_ms);
    if remaining_ms <= 0 {
        return t.tr("Expiring…", "即将到期…").to_owned();
    }
    let mins = remaining_ms.saturating_add(59_999) / 60_000;
    if mins < 60 {
        if t.zh {
            format!("剩余 {mins} 分钟")
        } else {
            format!("{mins} min left")
        }
    } else {
        let hours = mins / 60;
        let rem = mins % 60;
        if t.zh {
            if rem == 0 {
                format!("剩余 {hours} 小时")
            } else {
                format!("剩余 {hours} 小时 {rem} 分钟")
            }
        } else if rem == 0 {
            format!("{hours}h left")
        } else {
            format!("{hours}h {rem}m left")
        }
    }
}

pub(crate) fn safe_error_message(t: Theme, code: &str) -> &'static str {
    match code {
        "conflict" => t.tr(
            "Access state changed before your confirmation completed. Refresh and try again.",
            "确认前访问状态已变化，请刷新核对后再试。",
        ),
        "not_found" => t.tr(
            "That device grant, SSH lease, or port forward no longer exists. Refresh to update.",
            "该设备授权、SSH 租约或端口转发已不存在，请刷新查看最新状态。",
        ),
        "session_not_started" => t.tr(
            "No active session in this tab. Switch to a started session to revoke its device access.",
            "当前标签页没有已启动的会话。请切换到已启动会话后再撤回设备权限。",
        ),
        "operation_restricted" => t.tr(
            "This item is outside your visible sessions or restricted on this computer.",
            "该项不在当前可见会话范围内，或受本机权限限制。",
        ),
        "agent_unavailable" | "unsupported_op" => t.tr(
            "Access management is currently unavailable on this computer.",
            "此电脑暂不可用该访问管理功能。",
        ),
        "invalid_request" | "unexpected_field" => t.tr(
            "The request could not be verified. Refresh and try again.",
            "请求校验未通过，请刷新后重试。",
        ),
        "session_busy" => t.tr(
            "Another access operation is still running. Please wait a moment.",
            "另一项访问操作仍在执行中，请稍候。",
        ),
        _ => t.tr(
            "Could not complete the access request.",
            "无法完成该访问管理请求。",
        ),
    }
}

impl Workbench {
    pub(crate) fn sync_live_access_row(&mut self) {
        if let Some(session) = self.sessions.get(self.active) {
            self.live_access.sync_row(self.active, &session.project);
        }
    }

    pub(crate) fn load_live_access(&mut self, cx: &mut Context<Self>) {
        if self.live_access.needs_load() && self.services_ready() {
            self.request_access(json!({ "action": "list" }), PendingKind::Load, cx);
        }
    }

    pub(crate) fn refresh_live_access(&mut self, cx: &mut Context<Self>) {
        if self.live_access.is_busy() {
            return;
        }
        self.live_access.confirm = None;
        self.live_access.last_notice = None;
        self.request_access(json!({ "action": "refresh" }), PendingKind::Load, cx);
    }

    pub(crate) fn stage_access_mutation(&mut self, mutation: Mutation, cx: &mut Context<Self>) {
        if self.live_access.is_busy() {
            return;
        }
        if self
            .live_access
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| mutation.still_valid_for(snapshot))
        {
            self.live_access.confirm = Some(mutation);
            self.live_access.last_error = None;
            self.live_access.last_notice = None;
            cx.notify();
        }
    }

    pub(crate) fn cancel_access_mutation(&mut self, cx: &mut Context<Self>) {
        if self.live_access.confirm.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn confirm_access_mutation(&mut self, cx: &mut Context<Self>) {
        if self.live_access.is_busy() {
            return;
        }
        let Some(mutation) = self.live_access.confirm.take() else {
            return;
        };
        let Some(snapshot) = self.live_access.snapshot.as_ref() else {
            self.live_access.last_error = Some("conflict".to_owned());
            cx.notify();
            return;
        };
        if !mutation.still_valid_for(snapshot) {
            self.live_access.last_error = Some("conflict".to_owned());
            cx.notify();
            return;
        }
        let notice = mutation.notice(snapshot);
        self.request_access(mutation.payload(), PendingKind::Mutation(notice), cx);
    }

    pub(crate) fn dismiss_access_error(&mut self, cx: &mut Context<Self>) {
        if self.live_access.last_error.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn dismiss_access_notice(&mut self, cx: &mut Context<Self>) {
        if self.live_access.last_notice.take().is_some() {
            cx.notify();
        }
    }

    fn request_access(&mut self, data: Value, kind: PendingKind, cx: &mut Context<Self>) {
        if self.live_access.is_busy() {
            return;
        }
        let id = self.active;
        let Some(project) = self.sessions.get(id).map(|s| s.project.clone()) else {
            self.live_access.record_error("request_failed".to_owned());
            cx.notify();
            return;
        };
        if let Some(token) = self.send_service("access", id, data, cx) {
            self.live_access.bound_row = Some(id);
            self.live_access.bound_project = Some(project.clone());
            self.live_access.pending = Some(Pending {
                id,
                project,
                token,
                kind,
            });
            self.live_access.failed = false;
            self.live_access.last_error = None;
        } else {
            self.live_access.record_error("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn receive_access(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.active;
        let project = self
            .sessions
            .get(id)
            .filter(|_| id == active)
            .map(|s| s.project.as_str());
        if self.live_access.receive(id, token, active, project, result) {
            self.load_live_access(cx);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot_json(revision: u64) -> Value {
        json!({
            "revision": revision,
            "activeSessionBound": true,
            "activeSessionTitle": "Deploy API",
            "remotePairingSupported": false,
            "devices": {
                "status": "ok",
                "items": [
                    { "id": "ios-sim:00008110-AAA1", "platform": "ios-sim", "label": "00008110-AAA1" }
                ]
            },
            "leases": {
                "status": "ok",
                "items": [
                    {
                        "id": "lease-1",
                        "agentName": "Codex",
                        "serverAliases": ["prod-api-1"],
                        "serverCount": 1,
                        "groupLabel": "production",
                        "tier": "production",
                        "level": "exec",
                        "expiresAt": 1700001800000_i64,
                        "isCurrentSession": true,
                        "sessionTitle": "Deploy API"
                    }
                ]
            },
            "forwards": {
                "status": "ok",
                "items": [
                    {
                        "id": "fwd-1",
                        "serverAlias": "prod-api-1",
                        "remoteHost": "127.0.0.1",
                        "remotePort": 8080,
                        "localHost": "127.0.0.1",
                        "localPort": 41234,
                        "isCurrentSession": true,
                        "sessionTitle": "Deploy API"
                    }
                ]
            }
        })
    }

    #[test]
    fn mutation_payloads_target_single_confirmed_object_with_revision() {
        let forget = Mutation::ForgetDevice {
            device_id: "ios-sim:1234".to_owned(),
            revision: 2,
        };
        assert_eq!(
            forget.payload(),
            json!({
                "action": "forgetDevice",
                "deviceId": "ios-sim:1234",
                "confirmed": true,
                "expectedRevision": 2,
            })
        );
        let device = Mutation::RevokeDevice {
            device_id: "ios-sim:1234".to_owned(),
            revision: 3,
        };
        assert_eq!(
            device.payload(),
            json!({
                "action": "revokeDevice",
                "deviceId": "ios-sim:1234",
                "confirmed": true,
                "expectedRevision": 3,
            })
        );
        let lease = Mutation::RevokeLease {
            lease_id: "lease-1".to_owned(),
            revision: 4,
        };
        assert_eq!(
            lease.payload(),
            json!({
                "action": "revokeLease",
                "leaseId": "lease-1",
                "confirmed": true,
                "expectedRevision": 4,
            })
        );
        let forward = Mutation::StopForward {
            forward_id: "fwd-1".to_owned(),
            revision: 5,
        };
        assert_eq!(
            forward.payload(),
            json!({
                "action": "stopForward",
                "forwardId": "fwd-1",
                "confirmed": true,
                "expectedRevision": 5,
            })
        );
    }

    #[test]
    fn receive_validates_token_row_and_discards_stale_or_older_revisions() {
        let mut state = State {
            bound_row: Some(1),
            bound_project: Some("/repo-a".to_owned()),
            pending: Some(Pending {
                id: 1,
                project: "/repo-a".to_owned(),
                token: 7,
                kind: PendingKind::Load,
            }),
            ..Default::default()
        };

        // Wrong token and wrong row are ignored.
        assert!(!state.receive(1, 99, 1, Some("/repo-a"), Ok(sample_snapshot_json(1))));
        assert!(!state.receive(2, 7, 1, Some("/repo-a"), Ok(sample_snapshot_json(1))));
        assert!(state.is_busy());

        // Matching reply applies snapshot.
        assert!(state.receive(1, 7, 1, Some("/repo-a"), Ok(sample_snapshot_json(2))));
        assert!(!state.is_busy());
        assert_eq!(state.snapshot.as_ref().map(|s| s.revision), Some(2));

        // Older push event is ignored.
        assert!(!state.receive(0, 0, 1, Some("/repo-a"), Ok(sample_snapshot_json(1))));
        assert_eq!(state.snapshot.as_ref().map(|s| s.revision), Some(2));

        // Push event for a different active row is ignored.
        assert!(!state.receive(0, 0, 2, Some("/repo-b"), Ok(sample_snapshot_json(3))));

        // Newer push event for the same active row updates snapshot and clears stale confirm.
        state.confirm = Some(Mutation::StopForward {
            forward_id: "fwd-1".to_owned(),
            revision: 2,
        });
        let mut updated = sample_snapshot_json(3);
        updated["forwards"] = json!({ "status": "ok", "items": [] });
        assert!(state.receive(0, 0, 1, Some("/repo-a"), Ok(updated)));
        assert_eq!(state.snapshot.as_ref().map(|s| s.revision), Some(3));
        assert!(state.confirm.is_none());
    }

    #[test]
    fn row_switch_while_in_flight_discards_stale_reply_and_resets_state() {
        let mut state = State {
            bound_row: Some(0),
            bound_project: Some("/repo-a".to_owned()),
            pending: Some(Pending {
                id: 0,
                project: "/repo-a".to_owned(),
                token: 11,
                kind: PendingKind::Mutation(ActionNotice::LeaseRevoked("prod-api-1".to_owned())),
            }),
            ..Default::default()
        };

        assert!(state.receive(0, 11, 2, Some("/repo-b"), Ok(sample_snapshot_json(4))));
        assert!(state.snapshot.is_none());
        assert!(state.last_notice.is_none());
        assert!(state.needs_load());
    }

    #[test]
    fn conflict_error_clears_staged_confirmation_and_preserves_existing_snapshot() {
        let mut state = State {
            bound_row: Some(0),
            bound_project: Some("/repo-a".to_owned()),
            snapshot: Some(serde_json::from_value(sample_snapshot_json(2)).unwrap()),
            confirm: Some(Mutation::RevokeLease {
                lease_id: "lease-1".to_owned(),
                revision: 2,
            }),
            pending: Some(Pending {
                id: 0,
                project: "/repo-a".to_owned(),
                token: 15,
                kind: PendingKind::Mutation(ActionNotice::LeaseRevoked("prod-api-1".to_owned())),
            }),
            ..Default::default()
        };

        assert!(state.receive(0, 15, 0, Some("/repo-a"), Err("conflict".to_owned())));
        assert!(!state.failed);
        assert!(state.snapshot.is_some());
        assert!(state.confirm.is_none());
        assert_eq!(state.last_error.as_deref(), Some("conflict"));
    }

    #[test]
    fn partial_unavailable_and_error_sections_deserialize_distinctly_from_empty() {
        let raw = json!({
            "revision": 5,
            "activeSessionBound": false,
            "activeSessionTitle": null,
            "remotePairingSupported": false,
            "devices": { "status": "ok", "items": [] },
            "leases": { "status": "unavailable", "error": "operation_restricted" },
            "forwards": { "status": "error", "error": "request_failed" }
        });
        let snap: Snapshot = serde_json::from_value(raw).unwrap();
        assert_eq!(snap.devices.count(), Some(0));
        assert_eq!(snap.leases.count(), None);
        assert_eq!(snap.forwards.count(), None);
        assert!(matches!(
            snap.leases,
            Section::Unavailable { ref error } if error == "operation_restricted"
        ));
        assert!(matches!(
            snap.forwards,
            Section::Error { ref error } if error == "request_failed"
        ));
    }

    #[test]
    fn sync_row_resets_snapshot_and_staged_confirmation_on_row_or_project_change() {
        let mut state = State {
            bound_row: Some(1),
            bound_project: Some("/repo-a".to_owned()),
            snapshot: Some(serde_json::from_value(sample_snapshot_json(2)).unwrap()),
            confirm: Some(Mutation::RevokeDevice {
                device_id: "ios-sim:00008110-AAA1".to_owned(),
                revision: 2,
            }),
            ..Default::default()
        };

        // Same row and project keeps state intact.
        state.sync_row(1, "/repo-a");
        assert!(state.snapshot.is_some());
        assert!(state.confirm.is_some());

        // Switching row resets state so stale active-session metadata is never shown.
        state.sync_row(2, "/repo-a");
        assert!(state.snapshot.is_none());
        assert!(state.confirm.is_none());
        assert!(state.needs_load());
    }

    #[test]
    fn format_lease_targets_summarizes_aliases_and_overflow_count() {
        let lease = SshLease {
            id: "l1".to_owned(),
            agent_name: "Codex".to_owned(),
            server_aliases: vec![
                "web-1".to_owned(),
                "web-2".to_owned(),
                "web-3".to_owned(),
                "web-4".to_owned(),
            ],
            server_count: 5,
            group_label: None,
            tier: SshTier::Standard,
            level: SshLevel::Read,
            expires_at: None,
            is_current_session: true,
            session_title: None,
        };
        assert_eq!(format_lease_targets(&lease), "web-1, web-2, web-3 +2");
    }

    #[test]
    fn forget_device_works_without_active_session_and_rejects_stale_revision_or_missing_target() {
        let mut raw = sample_snapshot_json(2);
        raw["activeSessionBound"] = json!(false);
        raw["activeSessionTitle"] = Value::Null;
        let draft_snap: Snapshot = serde_json::from_value(raw).unwrap();

        let forget = Mutation::ForgetDevice {
            device_id: "ios-sim:00008110-AAA1".to_owned(),
            revision: 2,
        };
        let revoke = Mutation::RevokeDevice {
            device_id: "ios-sim:00008110-AAA1".to_owned(),
            revision: 2,
        };
        assert!(forget.still_valid_for(&draft_snap));
        assert!(!revoke.still_valid_for(&draft_snap));

        // Stale revision or missing device invalidates staged forget confirmation.
        let stale_rev = Mutation::ForgetDevice {
            device_id: "ios-sim:00008110-AAA1".to_owned(),
            revision: 1,
        };
        assert!(!stale_rev.still_valid_for(&draft_snap));
        let missing = Mutation::ForgetDevice {
            device_id: "android:emulator-5554".to_owned(),
            revision: 2,
        };
        assert!(!missing.still_valid_for(&draft_snap));

        // Successful read-back updates snapshot and surfaces DeviceForgotten notice.
        let notice = forget.notice(&draft_snap);
        assert_eq!(
            notice,
            ActionNotice::DeviceForgotten("00008110-AAA1".to_owned())
        );
        let mut state = State {
            bound_row: Some(0),
            bound_project: Some(String::new()),
            snapshot: Some(draft_snap.clone()),
            pending: Some(Pending {
                id: 0,
                project: String::new(),
                token: 21,
                kind: PendingKind::Mutation(notice.clone()),
            }),
            ..Default::default()
        };
        let mut after_forget = sample_snapshot_json(3);
        after_forget["activeSessionBound"] = json!(false);
        after_forget["activeSessionTitle"] = Value::Null;
        after_forget["devices"] = json!({ "status": "ok", "items": [] });
        assert!(state.receive(0, 21, 0, Some(""), Ok(after_forget)));
        assert_eq!(
            state.snapshot.as_ref().and_then(|s| s.devices.count()),
            Some(0)
        );
        assert_eq!(state.last_notice, Some(notice));
        assert!(state.last_error.is_none());

        // Host not_found failure clears staged confirmation and never pretends success.
        let mut err_state = State {
            bound_row: Some(0),
            bound_project: Some(String::new()),
            snapshot: Some(draft_snap),
            confirm: Some(forget),
            pending: Some(Pending {
                id: 0,
                project: String::new(),
                token: 22,
                kind: PendingKind::Mutation(ActionNotice::DeviceForgotten(
                    "00008110-AAA1".to_owned(),
                )),
            }),
            ..Default::default()
        };
        assert!(err_state.receive(0, 22, 0, Some(""), Err("not_found".to_owned())));
        assert!(err_state.confirm.is_none());
        assert!(err_state.last_notice.is_none());
        assert_eq!(err_state.last_error.as_deref(), Some("not_found"));
        assert!(err_state.snapshot.is_some());
    }
}
