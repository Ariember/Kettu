//! Local official protocol-bridge component state and `service = "providerBridge"` bridge
//! for GPUI `--live` mode (`id = 0`).
//! Isolated from provider library busy/refresh state so status failures or installs never
//! block normal model management or protocol conversion toggles.
use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Workbench, ui::Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum BridgePhase {
    Idle,
    Installing,
    Ready,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BridgeSnapshot {
    pub(crate) revision: u64,
    #[serde(default)]
    pub(crate) supported: bool,
    #[serde(default)]
    pub(crate) installed: bool,
    #[serde(default)]
    pub(crate) version: String,
    pub(crate) state: BridgePhase,
    #[serde(default)]
    pub(crate) progress: Option<f32>,
    #[serde(default)]
    pub(crate) reason: Option<String>,
}

impl BridgeSnapshot {
    pub(crate) fn can_install(&self) -> bool {
        self.supported
            && self.state != BridgePhase::Installing
            && (!self.installed
                || self.state == BridgePhase::Failed
                || matches!(
                    self.reason.as_deref(),
                    Some("version_mismatch" | "signature_invalid" | "verification_failed")
                ))
    }

    pub(crate) fn can_cancel(&self) -> bool {
        self.state == BridgePhase::Installing
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BridgeInstallConfirm {
    pub(crate) revision: u64,
}

impl BridgeInstallConfirm {
    pub(crate) fn still_valid_for(self, snapshot: &BridgeSnapshot) -> bool {
        snapshot.revision == self.revision && snapshot.can_install()
    }

    pub(crate) fn payload(self) -> Value {
        json!({
            "action": "install",
            "confirmed": true,
            "revision": self.revision,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingKind {
    Load,
    Install,
    Cancel,
}

struct Pending {
    id: usize,
    token: u32,
    kind: PendingKind,
}

#[derive(Default)]
pub(crate) struct BridgeState {
    pub(crate) snapshot: Option<BridgeSnapshot>,
    pending: Option<Pending>,
    pub(crate) failed: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) confirm: Option<BridgeInstallConfirm>,
}

impl BridgeState {
    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn is_cancelling(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.kind == PendingKind::Cancel)
    }

    pub(crate) fn is_installing(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.kind == PendingKind::Install)
            || self
                .snapshot
                .as_ref()
                .is_some_and(BridgeSnapshot::can_cancel)
    }

    pub(crate) fn needs_load(&self) -> bool {
        self.pending.is_none() && self.snapshot.is_none() && !self.failed
    }

    pub(crate) fn receive(&mut self, id: usize, token: u32, result: Result<Value, String>) -> bool {
        if id != 0 {
            return false;
        }
        if token != 0
            && self
                .pending
                .take_if(|p| p.token == token && p.id == 0)
                .is_none()
        {
            return false;
        }

        let snapshot = match result {
            Ok(data) => match serde_json::from_value::<BridgeSnapshot>(data) {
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

        self.apply_snapshot(snapshot);
        true
    }

    fn record_error(&mut self, code: String) {
        if matches!(
            code.as_str(),
            "conflict"
                | "not_found"
                | "operation_restricted"
                | "unsupported"
                | "unsupported_platform"
                | "unsupported_op"
                | "invalid_request"
        ) {
            self.confirm = None;
        }
        self.last_error = Some(code);
        if self.snapshot.is_none() {
            self.failed = true;
        }
    }

    fn apply_snapshot(&mut self, snapshot: BridgeSnapshot) {
        if let Some(confirm) = self.confirm
            && !confirm.still_valid_for(&snapshot)
        {
            self.confirm = None;
        }
        self.snapshot = Some(snapshot);
        self.failed = false;
        self.last_error = None;
    }
}

pub(crate) fn progress_percent(progress: Option<f32>) -> Option<u8> {
    let raw = progress?;
    if !raw.is_finite() {
        return None;
    }
    let clamped = raw.clamp(0.0, 1.0);
    Some((clamped * 100.0).round() as u8)
}

pub(crate) fn safe_bridge_reason(t: Theme, code: &str) -> &'static str {
    match code {
        "unsupported" | "unsupported_platform" | "unsupported_op" => t.tr(
            "The official local protocol bridge component is not supported on this platform.",
            "当前平台暂不支持本机官方协议转换组件。",
        ),
        "not_installed" => t.tr(
            "The official signed protocol bridge component is not installed yet.",
            "尚未安装官方签名的协议转换组件。",
        ),
        "version_mismatch" => t.tr(
            "Installed protocol bridge version does not match this Kettu build. Reinstall to update.",
            "已安装的协议转换组件版本与当前 Kettu 不匹配，请重新安装。",
        ),
        "signature_invalid" | "verification_failed" | "untrusted_binary" => t.tr(
            "Official signature or digest verification failed. The component was blocked for safety.",
            "官方签名或摘要校验未通过，出于安全原因已阻止安装或加载该组件。",
        ),
        "install_failed" | "download_failed" => t.tr(
            "Could not download or install the official protocol bridge component.",
            "无法下载或安装官方协议转换组件。",
        ),
        "cancelled" | "aborted" => t.tr(
            "Protocol bridge installation was cancelled.",
            "协议转换组件安装已取消。",
        ),
        "conflict" => t.tr(
            "Protocol bridge status changed before confirmation completed. Refresh and try again.",
            "确认完成前协议转换组件状态已变化，请刷新核对后再试。",
        ),
        "session_busy" => t.tr(
            "Another protocol bridge operation is already running.",
            "另一项协议转换组件操作正在执行中。",
        ),
        "invalid_request" | "unexpected_field" => t.tr(
            "The protocol bridge request could not be validated. Refresh and try again.",
            "协议转换组件请求未通过校验，请刷新后重试。",
        ),
        "forbidden" => t.tr(
            "Installing the official protocol bridge requires explicit confirmation.",
            "下载并安装官方协议转换组件需要你明确确认。",
        ),
        "operation_restricted" | "agent_unavailable" => t.tr(
            "The local protocol bridge service is unavailable in this session.",
            "当前会话不可用本机协议转换组件服务。",
        ),
        _ => t.tr(
            "Could not complete the protocol bridge request.",
            "无法完成协议转换组件请求。",
        ),
    }
}

impl Workbench {
    pub(crate) fn load_provider_bridge(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.bridge.needs_load() && self.services_ready() {
            self.request_provider_bridge(json!({ "action": "status" }), PendingKind::Load, cx);
        }
    }

    pub(crate) fn refresh_provider_bridge(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.bridge.is_busy() {
            return;
        }
        self.live_providers.bridge.confirm = None;
        self.request_provider_bridge(json!({ "action": "status" }), PendingKind::Load, cx);
    }

    pub(crate) fn stage_provider_bridge_install(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.bridge.is_busy() {
            return;
        }
        let Some(snapshot) = self.live_providers.bridge.snapshot.as_ref() else {
            return;
        };
        let confirm = BridgeInstallConfirm {
            revision: snapshot.revision,
        };
        if confirm.still_valid_for(snapshot) {
            self.live_providers.bridge.confirm = Some(confirm);
            self.live_providers.bridge.last_error = None;
            cx.notify();
        }
    }

    pub(crate) fn cancel_provider_bridge_confirm(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.bridge.confirm.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn confirm_provider_bridge_install(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.bridge.is_busy() {
            return;
        }
        let Some(confirm) = self.live_providers.bridge.confirm.take() else {
            return;
        };
        let Some(snapshot) = self.live_providers.bridge.snapshot.as_ref() else {
            self.live_providers.bridge.last_error = Some("conflict".to_owned());
            cx.notify();
            return;
        };
        if !confirm.still_valid_for(snapshot) {
            self.live_providers.bridge.last_error = Some("conflict".to_owned());
            cx.notify();
            return;
        }
        self.request_provider_bridge(confirm.payload(), PendingKind::Install, cx);
    }

    /// Immediately cancels an in-flight protocol bridge installation without confirmation.
    pub(crate) fn cancel_provider_bridge_install(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.bridge.is_cancelling() {
            return;
        }
        self.live_providers.bridge.confirm = None;
        if let Some(token) =
            self.send_service("providerBridge", 0, json!({ "action": "cancel" }), cx)
        {
            self.live_providers.bridge.pending = Some(Pending {
                id: 0,
                token,
                kind: PendingKind::Cancel,
            });
            self.live_providers.bridge.last_error = None;
        } else {
            self.live_providers
                .bridge
                .record_error("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn dismiss_provider_bridge_error(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.bridge.last_error.take().is_some() {
            cx.notify();
        }
    }

    fn request_provider_bridge(&mut self, data: Value, kind: PendingKind, cx: &mut Context<Self>) {
        if self.live_providers.bridge.is_busy() {
            return;
        }
        if let Some(token) = self.send_service("providerBridge", 0, data, cx) {
            self.live_providers.bridge.pending = Some(Pending { id: 0, token, kind });
            self.live_providers.bridge.failed = false;
            self.live_providers.bridge.last_error = None;
        } else {
            self.live_providers
                .bridge
                .record_error("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn receive_provider_bridge(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_providers.bridge.receive(id, token, result) {
            cx.notify();
        }
    }

    pub(crate) fn disconnect_provider_bridge(&mut self) {
        self.live_providers.bridge = BridgeState::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap_json(
        revision: u64,
        installed: bool,
        state: &str,
        progress: Option<f32>,
        reason: Option<&str>,
    ) -> Value {
        let mut obj = json!({
            "revision": revision,
            "supported": true,
            "installed": installed,
            "version": "1.2.3",
            "state": state,
        });
        if let Some(p) = progress {
            obj["progress"] = json!(p);
        }
        if let Some(r) = reason {
            obj["reason"] = json!(r);
        }
        obj
    }

    #[test]
    fn receive_enforces_id_zero_token_matching_and_monotonic_revisions() {
        let mut state = BridgeState::default();
        assert!(state.needs_load());

        state.pending = Some(Pending {
            id: 0,
            token: 11,
            kind: PendingKind::Load,
        });

        // Non-zero session id and mismatched tokens are ignored without clearing pending.
        assert!(!state.receive(1, 11, Ok(snap_json(1, false, "idle", None, None))));
        assert!(!state.receive(1, 0, Ok(snap_json(1, false, "idle", None, None))));
        assert!(!state.receive(0, 99, Ok(snap_json(1, false, "idle", None, None))));
        assert!(state.is_busy());

        // Matching reply commits snapshot and clears pending.
        assert!(state.receive(
            0,
            11,
            Ok(snap_json(2, false, "idle", None, Some("not_installed")))
        ));
        assert!(!state.is_busy());
        assert_eq!(state.snapshot.as_ref().unwrap().revision, 2);

        // Older or equal async push (token = 0) never rolls back newer state.
        assert!(!state.receive(0, 0, Ok(snap_json(2, true, "ready", None, None))));
        assert!(!state.receive(0, 0, Ok(snap_json(1, true, "ready", None, None))));

        // Newer async push streams installing progress cleanly.
        assert!(state.receive(0, 0, Ok(snap_json(3, false, "installing", Some(0.5), None))));
        assert!(state.is_installing());
        assert_eq!(
            progress_percent(state.snapshot.as_ref().unwrap().progress),
            Some(50)
        );
    }

    #[test]
    fn stale_confirm_clears_on_revision_bump_and_install_payload_is_explicit() {
        let mut state = BridgeState {
            pending: Some(Pending {
                id: 0,
                token: 4,
                kind: PendingKind::Load,
            }),
            ..BridgeState::default()
        };
        assert!(state.receive(
            0,
            4,
            Ok(snap_json(5, false, "idle", None, Some("not_installed")))
        ));
        let confirm = BridgeInstallConfirm { revision: 5 };
        assert!(confirm.still_valid_for(state.snapshot.as_ref().unwrap()));
        assert_eq!(
            confirm.payload(),
            json!({
                "action": "install",
                "confirmed": true,
                "revision": 5,
            })
        );
        state.confirm = Some(confirm);

        // Any newer snapshot invalidates the revision-bound confirmation.
        assert!(state.receive(
            0,
            0,
            Ok(snap_json(6, false, "idle", None, Some("not_installed")))
        ));
        assert!(state.confirm.is_none());

        // Ready + installed disallows install; version_mismatch allows reinstall.
        assert!(state.receive(0, 0, Ok(snap_json(7, true, "ready", None, None))));
        assert!(!state.snapshot.as_ref().unwrap().can_install());
        assert!(state.receive(
            0,
            0,
            Ok(snap_json(8, true, "failed", None, Some("version_mismatch")))
        ));
        assert!(state.snapshot.as_ref().unwrap().can_install());
    }

    #[test]
    fn cancel_preempts_old_install_token_and_errors_never_fake_success() {
        let mut state = BridgeState {
            pending: Some(Pending {
                id: 0,
                token: 20,
                kind: PendingKind::Install,
            }),
            ..BridgeState::default()
        };
        // Simulate immediate cancel replacing pending token with 21.
        state.pending = Some(Pending {
            id: 0,
            token: 21,
            kind: PendingKind::Cancel,
        });
        assert!(state.is_cancelling());

        // Late reply from old install token 20 is dropped.
        assert!(!state.receive(0, 20, Ok(snap_json(9, true, "ready", None, None))));
        assert!(state.is_cancelling());

        // Cancel reply commits cleanly.
        assert!(state.receive(
            0,
            21,
            Ok(snap_json(10, false, "idle", None, Some("cancelled")))
        ));
        assert!(!state.is_busy());
        assert_eq!(
            state.snapshot.as_ref().unwrap().reason.as_deref(),
            Some("cancelled")
        );

        // Error on initial load sets failed without pretending empty success.
        let mut fresh = BridgeState {
            pending: Some(Pending {
                id: 0,
                token: 1,
                kind: PendingKind::Load,
            }),
            ..BridgeState::default()
        };
        assert!(fresh.receive(0, 1, Err("request_failed".to_owned())));
        assert!(fresh.failed);
        assert!(fresh.snapshot.is_none());
        assert_eq!(fresh.last_error.as_deref(), Some("request_failed"));
        assert!(!fresh.needs_load());
    }

    #[test]
    fn progress_percent_clamps_unit_interval_safely() {
        assert_eq!(progress_percent(None), None);
        assert_eq!(progress_percent(Some(f32::NAN)), None);
        assert_eq!(progress_percent(Some(-0.2)), Some(0));
        assert_eq!(progress_percent(Some(0.0)), Some(0));
        assert_eq!(progress_percent(Some(0.425)), Some(43));
        assert_eq!(progress_percent(Some(1.0)), Some(100));
        assert_eq!(progress_percent(Some(1.5)), Some(100));
    }
}
