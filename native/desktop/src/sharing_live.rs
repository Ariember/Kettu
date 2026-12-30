//! Live local desktop sharing state and `service = "sharing"` bridge for GPUI `--live` mode.
//! Tracks local desktop sharing status (read-only status queries + push updates), immediate
//! viewer disconnect (`disconnectAll`), immediate stop (`stop`), and the global active sharing
//! indicator. Plugin installation and enablement follow upstream's Marketplace single-home flow.
mod view;

use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Workbench, ui::Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SharingMode {
    View,
    Control,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SharingPhase {
    Off,
    Installing,
    Starting,
    Ready,
    Sharing,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    pub(crate) revision: u64,
    #[serde(default)]
    pub(crate) supported: bool,
    #[serde(default)]
    pub(crate) listening: bool,
    #[serde(default)]
    pub(crate) installed: bool,
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) permissions_ready: bool,
    #[serde(default)]
    pub(crate) viewer_count: usize,
    #[serde(default)]
    pub(crate) controller: Option<String>,
    #[serde(default)]
    pub(crate) mode: Option<SharingMode>,
    pub(crate) state: SharingPhase,
    #[serde(default)]
    pub(crate) progress: Option<f32>,
    #[serde(default)]
    pub(crate) reason: Option<String>,
}

impl Snapshot {
    pub(crate) fn can_stop(&self) -> bool {
        self.enabled
            || self.viewer_count > 0
            || matches!(
                self.state,
                SharingPhase::Installing
                    | SharingPhase::Starting
                    | SharingPhase::Ready
                    | SharingPhase::Sharing
            )
    }

    pub(crate) fn show_global_indicator(&self) -> bool {
        self.can_stop()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingKind {
    Load,
    Stop,
    DisconnectAll,
}

struct Pending {
    id: usize,
    token: u32,
    kind: PendingKind,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) snapshot: Option<Snapshot>,
    pending: Option<Pending>,
    pub(crate) failed: bool,
    pub(crate) last_error: Option<String>,
}

impl State {
    fn can_edit_preferences(&self) -> bool {
        !self.is_stopping()
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.supported && s.installed && s.enabled && s.permissions_ready)
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn is_stopping(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.kind == PendingKind::Stop)
    }

    pub(crate) fn is_disconnecting(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.kind == PendingKind::DisconnectAll)
    }

    pub(crate) fn needs_load(&self) -> bool {
        self.pending.is_none() && self.snapshot.is_none() && !self.failed
    }

    pub(crate) fn receive(&mut self, id: usize, token: u32, result: Result<Value, String>) -> bool {
        if token == 0 {
            if id != 0 {
                return false;
            }
        } else if self
            .pending
            .take_if(|p| p.token == token && p.id == id)
            .is_none()
        {
            return false;
        }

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

        self.apply_snapshot(snapshot);
        true
    }

    fn record_error(&mut self, code: String) {
        self.last_error = Some(code);
        if self.snapshot.is_none() {
            self.failed = true;
        }
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot) {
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
    let clamped = raw.clamp(0.0, 100.0);
    let scaled = if clamped > 0.0 && clamped < 1.0 {
        clamped * 100.0
    } else {
        clamped
    };
    Some(scaled.round() as u8)
}

pub(crate) fn safe_reason_message(t: Theme, code: &str) -> &'static str {
    match code {
        "unsupported" | "unsupported_platform" => t.tr(
            "Local desktop sharing is not supported on this computer.",
            "此电脑暂不支持本机桌面共享。",
        ),
        "unsupported_op" => t.tr(
            "This desktop sharing action is unavailable in the current host service.",
            "当前主机服务暂不支持该桌面共享操作。",
        ),
        "not_installed" => t.tr(
            "The official Remote Desktop component is not installed yet.",
            "尚未安装官方签名的远程桌面组件。",
        ),
        "not_listening" | "offline" => t.tr(
            "Enable direct access or connect a premium or private relay to share this desktop.",
            "请先开启直连，或连接优质中继或自建中继，再共享本机桌面。",
        ),
        "permissions_required"
        | "permission_denied"
        | "screen_recording_denied"
        | "accessibility_denied" => t.tr(
            "System screen recording or accessibility permissions are required. Grant them in system settings, then retry.",
            "缺少系统录屏或辅助功能权限，请在系统设置中授权后再试。",
        ),
        "version_mismatch" => t.tr(
            "Installed Remote Desktop component version does not match this Oinas build. Reinstall before sharing.",
            "已安装的远程桌面组件版本与当前 Oinas 不匹配，请重新安装后再共享。",
        ),
        "signature_invalid" | "verification_failed" | "untrusted_binary" => t.tr(
            "Official signature verification failed. The component was blocked for safety.",
            "官方签名校验未通过，出于安全原因已阻止加载或安装该组件。",
        ),
        "install_failed" | "download_failed" => t.tr(
            "Could not download or install the official Remote Desktop component.",
            "无法下载或安装官方远程桌面组件。",
        ),
        "cancelled" | "aborted" => t.tr(
            "The desktop sharing operation was stopped.",
            "桌面共享操作已停止。",
        ),
        "start_failed" => t.tr(
            "Could not start local desktop sharing.",
            "无法启动本机桌面共享。",
        ),
        "forbidden" => t.tr(
            "Desktop sharing requires explicit confirmation for this session.",
            "本机桌面共享需要你在本次会话中明确确认后才能开启。",
        ),
        "conflict" => t.tr(
            "Desktop sharing state changed before your confirmation completed. Refresh and try again.",
            "确认完成前桌面共享状态已变化，请刷新核对后再试。",
        ),
        "session_busy" => t.tr(
            "Another desktop sharing operation is already running.",
            "另一项桌面共享操作正在执行中。",
        ),
        "invalid_request" | "unexpected_field" => t.tr(
            "The desktop sharing request could not be validated. Refresh and try again.",
            "桌面共享请求校验未通过，请刷新后重试。",
        ),
        "operation_restricted" | "agent_unavailable" => t.tr(
            "Local desktop sharing is unavailable in this session.",
            "当前会话不可用本机桌面共享功能。",
        ),
        _ => t.tr(
            "Could not complete the desktop sharing request.",
            "无法完成该桌面共享请求。",
        ),
    }
}

impl Workbench {
    pub(crate) fn remote_desktop_preferences_available(&self) -> bool {
        self.live.is_some()
            && !self.is_remote_workspace()
            && self.settings.host_scope.is_none()
            && self.live_settings.loaded()
            && self.live_sharing.can_edit_preferences()
    }

    pub(crate) fn load_live_sharing(&mut self, cx: &mut Context<Self>) {
        if self.live_sharing.needs_load() && self.services_ready() {
            self.request_sharing(json!({ "action": "status" }), PendingKind::Load, cx);
        }
    }

    pub(crate) fn refresh_live_sharing(&mut self, cx: &mut Context<Self>) {
        if self.live_sharing.is_busy() || !self.services_ready() {
            return;
        }
        self.request_sharing(json!({ "action": "status" }), PendingKind::Load, cx);
    }

    /// Immediately disconnects all active remote viewers without disabling local desktop sharing.
    pub(crate) fn disconnect_all_live_sharing_viewers(&mut self, cx: &mut Context<Self>) {
        if self.live_sharing.is_stopping() || self.live_sharing.is_disconnecting() {
            return;
        }
        if let Some(token) =
            self.send_service("sharing", 0, json!({ "action": "disconnectAll" }), cx)
        {
            self.live_sharing.pending = Some(Pending {
                id: 0,
                token,
                kind: PendingKind::DisconnectAll,
            });
            self.live_sharing.last_error = None;
        } else {
            self.live_sharing.record_error("request_failed".to_owned());
        }
        cx.notify();
    }

    /// Immediately stops sharing or interrupts an in-flight install/start without confirmation.
    pub(crate) fn stop_live_sharing(&mut self, cx: &mut Context<Self>) {
        if let Some(token) = self.send_service("sharing", 0, json!({ "action": "stop" }), cx) {
            self.live_sharing.pending = Some(Pending {
                id: 0,
                token,
                kind: PendingKind::Stop,
            });
            self.live_sharing.last_error = None;
        } else {
            self.live_sharing.record_error("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn dismiss_sharing_error(&mut self, cx: &mut Context<Self>) {
        if self.live_sharing.last_error.take().is_some() {
            cx.notify();
        }
    }

    fn request_sharing(&mut self, data: Value, kind: PendingKind, cx: &mut Context<Self>) {
        if self.live_sharing.is_busy() {
            return;
        }
        // Sharing service is local-runtime profile-scoped and always uses id = 0.
        if let Some(token) = self.send_service("sharing", 0, data, cx) {
            self.live_sharing.pending = Some(Pending { id: 0, token, kind });
            self.live_sharing.failed = false;
            self.live_sharing.last_error = None;
        } else {
            self.live_sharing.record_error("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn receive_sharing(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_sharing.receive(id, token, result) {
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot(
        revision: u64,
        listening: bool,
        installed: bool,
        enabled: bool,
        state: &str,
    ) -> Value {
        json!({
            "revision": revision,
            "supported": true,
            "listening": listening,
            "installed": installed,
            "enabled": enabled,
            "permissionsReady": true,
            "viewerCount": if state == "sharing" { 1 } else { 0 },
            "controller": if state == "sharing" { Value::String("Alice Mac".to_owned()) } else { Value::Null },
            "mode": if state == "sharing" { Value::String("control".to_owned()) } else { Value::Null },
            "state": state,
        })
    }

    #[test]
    fn desktop_preferences_require_an_enabled_local_component_and_permissions() {
        let mut state = State::default();
        assert!(!state.can_edit_preferences());
        assert!(state.receive(0, 0, Ok(sample_snapshot(1, true, true, false, "off"))));
        assert!(!state.can_edit_preferences());
        for (i, field) in ["installed", "supported", "permissionsReady"]
            .into_iter()
            .enumerate()
        {
            let mut blocked = sample_snapshot(i as u64 + 2, true, true, true, "ready");
            blocked[field] = json!(false);
            assert!(state.receive(0, 0, Ok(blocked)));
            assert!(!state.can_edit_preferences());
        }
        assert!(state.receive(0, 0, Ok(sample_snapshot(5, true, true, true, "ready"))));
        assert!(state.can_edit_preferences());
        assert!(state.receive(0, 0, Ok(sample_snapshot(6, true, true, true, "sharing"))));
        assert!(state.can_edit_preferences());
        state.pending = Some(Pending {
            id: 0,
            token: 1,
            kind: PendingKind::Stop,
        });
        assert!(!state.can_edit_preferences());
        assert!(state.receive(0, 1, Ok(sample_snapshot(7, true, true, false, "off"))));
        assert!(!state.can_edit_preferences());
    }

    #[test]
    fn state_tracks_load_errors_and_global_indicator_visibility() {
        let mut state = State::default();
        assert!(state.needs_load());
        assert!(!state.is_busy());

        state.pending = Some(Pending {
            id: 0,
            token: 1,
            kind: PendingKind::Load,
        });
        assert!(!state.needs_load());
        assert!(state.receive(0, 1, Err("operation_restricted".to_owned())));
        assert!(state.failed);
        assert_eq!(state.last_error.as_deref(), Some("operation_restricted"));

        // Receiving a valid snapshot clears failed/last_error and updates indicator visibility.
        assert!(state.receive(0, 0, Ok(sample_snapshot(2, true, true, false, "off"))));
        assert!(!state.failed);
        assert!(state.last_error.is_none());
        assert!(
            !state
                .snapshot
                .as_ref()
                .is_some_and(Snapshot::show_global_indicator)
        );

        assert!(state.receive(0, 0, Ok(sample_snapshot(3, true, true, true, "ready"))));
        assert!(
            state
                .snapshot
                .as_ref()
                .is_some_and(Snapshot::show_global_indicator)
        );
    }

    #[test]
    fn receive_validates_tokens_revisions_and_stop_preemption() {
        let mut state = State {
            pending: Some(Pending {
                id: 0,
                token: 10,
                kind: PendingKind::Load,
            }),
            ..Default::default()
        };

        // Push progress update arrives while install is running in Marketplace.
        let mut installing = sample_snapshot(2, true, false, false, "installing");
        installing["progress"] = json!(0.45);
        assert!(state.receive(0, 0, Ok(installing)));
        assert_eq!(
            progress_percent(state.snapshot.as_ref().and_then(|s| s.progress)),
            Some(45)
        );
        assert!(state.snapshot.as_ref().is_some_and(Snapshot::can_stop));

        // User hits Stop while install is still running: pending token moves to Stop (token 11).
        state.pending = Some(Pending {
            id: 0,
            token: 11,
            kind: PendingKind::Stop,
        });
        // Superseded request error (token 10) is ignored.
        assert!(!state.receive(0, 10, Err("install_failed".to_owned())));
        assert!(state.is_stopping());

        // Stop reply transitions cleanly back to off.
        assert!(state.receive(0, 11, Ok(sample_snapshot(3, true, false, false, "off"))));
        assert!(!state.is_busy());
        assert!(!state.snapshot.as_ref().is_some_and(Snapshot::can_stop));

        // Older push is ignored.
        assert!(!state.receive(0, 0, Ok(sample_snapshot(2, true, true, true, "sharing"))));
        assert_eq!(state.snapshot.as_ref().map(|s| s.revision), Some(3));
    }

    #[test]
    fn disconnect_all_clears_viewers_while_keeping_sharing_ready() {
        let mut state = State::default();
        assert!(state.receive(0, 0, Ok(sample_snapshot(4, true, true, true, "sharing"))));
        assert_eq!(state.snapshot.as_ref().map(|s| s.viewer_count), Some(1));

        state.pending = Some(Pending {
            id: 0,
            token: 21,
            kind: PendingKind::DisconnectAll,
        });
        assert!(state.is_disconnecting());

        // DisconnectAll returns ready snapshot with 0 viewers and sharing still enabled.
        assert!(state.receive(0, 21, Ok(sample_snapshot(5, true, true, true, "ready"))));
        assert!(!state.is_disconnecting());
        assert!(!state.is_busy());
        let snap = state.snapshot.as_ref().unwrap();
        assert_eq!(snap.state, SharingPhase::Ready);
        assert!(snap.enabled);
        assert_eq!(snap.viewer_count, 0);
        assert!(snap.controller.is_none());
    }
}
