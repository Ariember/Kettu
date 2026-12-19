//! Local live Mobile Devices pane (`service = "devices"`).
//! Restricted to started local live sessions, strictly isolated per session row,
//! with explicit user-initiated scanning, confirmation for mutating/control actions,
//! bounded off-UI-thread PNG screenshot decoding, and immediate teardown on close,
//! session switch, disconnect, or permission changes.
mod frame;
mod protocol;
mod view;

use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, AppContext as _, Bounds, Context, Entity, Pixels, Point, Subscription, Window,
};
use gpui_component::input::{InputEvent, InputState};
use serde_json::Value;

use crate::{Pane, Workbench};
use frame::{
    DecodedDeviceFrame, FrameDecodeError, decode_png_frame, normalize_device_tap,
    validate_raw_frame,
};
use protocol::{
    DeviceAction, DeviceButton, DeviceControl, DeviceEntry, DeviceEnvironment, DeviceHolder,
    DeviceInputPayload, DevicesResponse, RawDeviceFrame, TextValidationError,
    build_capture_request, build_confirmed_request, build_input_request, build_list_request,
    parse_devices_response, validate_text_input,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub(super) revision: u64,
    pub(super) environment: DeviceEnvironment,
    pub(super) devices: Vec<DeviceEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingRequest {
    pub(super) token: u32,
    pub(super) row_id: usize,
    pub(super) session_key: String,
    pub(super) action: DeviceAction,
    pub(super) device_id: Option<String>,
    pub(super) view_generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ConfirmAction {
    pub(super) action: DeviceAction,
    pub(super) device_id: String,
    pub(super) device_name: String,
    pub(super) is_virtual_shutdown: bool,
    pub(super) revision: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum ApplyOutcome {
    Updated,
    DecodeFrame(RawDeviceFrame),
    RequestCapture { device_id: String, revision: u64 },
}

#[derive(Default)]
pub(crate) struct State {
    bound_row: Option<usize>,
    bound_session: Option<String>,
    pub(super) snapshot: Option<Snapshot>,
    pub(super) selected_device_id: Option<String>,
    pub(super) show_list: bool,
    pub(super) frame: Option<DecodedDeviceFrame>,
    pub(super) frame_error: Option<String>,
    pub(super) decoding: bool,
    view_generation: u64,
    decode_generation: u64,
    pub(super) pending: Option<PendingRequest>,
    pub(super) confirm: Option<ConfirmAction>,
    pub(super) error: Option<String>,
    pub(super) input_error: Option<TextValidationError>,
    pub(super) last_tap: Option<(f64, f64)>,
    pub(super) viewport_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(super) text_input: Option<Entity<InputState>>,
    _text_subscription: Option<Subscription>,
    last_zh: Option<bool>,
}

impl State {
    pub(super) fn is_busy(&self) -> bool {
        self.pending.is_some() || self.decoding
    }

    pub(super) fn clear_frame(&mut self) {
        self.decode_generation = self.decode_generation.wrapping_add(1);
        self.frame = None;
        self.frame_error = None;
        self.decoding = false;
        self.last_tap = None;
        self.viewport_bounds.set(None);
    }

    /// Immediately stops displaying any screenshot and invalidates in-flight captures/decodes.
    pub(crate) fn clear_view(&mut self) {
        self.view_generation = self.view_generation.wrapping_add(1);
        self.clear_frame();
    }

    pub(crate) fn disconnect(&mut self) {
        self.view_generation = self.view_generation.wrapping_add(1);
        self.decode_generation = self.decode_generation.wrapping_add(1);
        self.bound_row = None;
        self.bound_session = None;
        self.snapshot = None;
        self.selected_device_id = None;
        self.show_list = false;
        self.frame = None;
        self.frame_error = None;
        self.decoding = false;
        self.pending = None;
        self.confirm = None;
        self.error = None;
        self.input_error = None;
        self.last_tap = None;
        self.viewport_bounds.set(None);
        self.text_input = None;
        self._text_subscription = None;
        self.last_zh = None;
    }

    /// Resets all session-scoped device data whenever the active row or local session changes.
    /// Returns `true` when the binding changed and any text draft should also be cleared.
    pub(super) fn sync_binding(
        &mut self,
        row_id: Option<usize>,
        session_key: Option<&str>,
    ) -> bool {
        if self.bound_row == row_id && self.bound_session.as_deref() == session_key {
            return false;
        }
        self.view_generation = self.view_generation.wrapping_add(1);
        self.decode_generation = self.decode_generation.wrapping_add(1);
        self.bound_row = row_id;
        self.bound_session = session_key.map(str::to_owned);
        self.snapshot = None;
        self.selected_device_id = None;
        self.show_list = false;
        self.frame = None;
        self.frame_error = None;
        self.decoding = false;
        self.pending = None;
        self.confirm = None;
        self.error = None;
        self.input_error = None;
        self.last_tap = None;
        self.viewport_bounds.set(None);
        true
    }

    pub(super) fn selected_device(&self) -> Option<&DeviceEntry> {
        let id = self.selected_device_id.as_deref()?;
        self.snapshot
            .as_ref()?
            .devices
            .iter()
            .find(|dev| dev.id == id)
    }

    pub(super) fn revision(&self) -> Option<u64> {
        self.snapshot.as_ref().map(|s| s.revision)
    }

    fn take_matching_pending(
        &mut self,
        row_id: usize,
        token: u32,
        current_session: &str,
    ) -> Option<PendingRequest> {
        if token == 0 {
            return None;
        }
        let matches = self.pending.as_ref().is_some_and(|p| {
            p.token == token
                && p.row_id == row_id
                && p.session_key == current_session
                && self.bound_row == Some(row_id)
                && self.bound_session.as_deref() == Some(current_session)
        });
        if matches { self.pending.take() } else { None }
    }

    fn apply_error(&mut self, pending: &PendingRequest, code: String) {
        if matches!(
            code.as_str(),
            "operation_restricted"
                | "not_found"
                | "conflict"
                | "session_not_started"
                | "session_closed"
                | "disconnected"
        ) {
            self.clear_frame();
            self.confirm = None;
        }
        if pending.action == DeviceAction::Capture {
            self.frame_error = Some(code);
        } else {
            self.error = Some(code);
        }
    }

    fn apply_response(
        &mut self,
        pending: &PendingRequest,
        resp: DevicesResponse,
        pane_visible: bool,
    ) -> ApplyOutcome {
        let DevicesResponse {
            action,
            revision,
            environment,
            devices,
            frame,
            ..
        } = resp;

        self.snapshot = Some(Snapshot {
            revision,
            environment,
            devices,
        });
        self.error = None;
        self.confirm = None;
        self.input_error = None;

        if action == DeviceAction::Open
            && let Some(opened_id) = pending.device_id.as_deref()
            && self.snapshot.as_ref().is_some_and(|s| {
                s.devices
                    .iter()
                    .any(|d| d.id == opened_id && d.holder == DeviceHolder::Here)
            })
        {
            if self.selected_device_id.as_deref() != Some(opened_id) {
                self.clear_frame();
                self.selected_device_id = Some(opened_id.to_owned());
            }
            self.show_list = false;
        }

        if action == DeviceAction::Close
            && pending.device_id.as_deref() == self.selected_device_id.as_deref()
        {
            self.clear_frame();
            self.selected_device_id = None;
        }

        // Re-validate currently selected device against latest permissions, holder, and state.
        let selected_valid_here = self
            .selected_device()
            .is_some_and(|dev| dev.holder == DeviceHolder::Here);
        if !selected_valid_here {
            self.clear_frame();
            self.selected_device_id = self
                .snapshot
                .as_ref()
                .and_then(|s| s.devices.iter().find(|d| d.holder == DeviceHolder::Here))
                .map(|d| d.id.clone());
        } else if !self.selected_device().is_some_and(DeviceEntry::can_capture) {
            // Permission, problem, or power state changed: immediately drop any displayed image.
            self.clear_frame();
        }

        if let Some(existing_frame) = self.frame.as_ref()
            && self.selected_device_id.as_deref() != Some(existing_frame.device_id.as_str())
        {
            self.clear_frame();
        }

        let same_view = pane_visible && self.view_generation == pending.view_generation;
        if !same_view {
            if action == DeviceAction::Capture {
                self.clear_frame();
            }
            return ApplyOutcome::Updated;
        }

        match action {
            DeviceAction::Capture => {
                let Some(raw_frame) = frame else {
                    self.clear_frame();
                    self.frame_error = Some("invalid_frame".into());
                    return ApplyOutcome::Updated;
                };
                let target_ready = self
                    .selected_device()
                    .is_some_and(|d| d.id == raw_frame.device_id && d.can_capture());
                if !target_ready {
                    self.clear_frame();
                    return ApplyOutcome::Updated;
                }
                if validate_raw_frame(&raw_frame).is_err() {
                    self.clear_frame();
                    self.frame_error = Some("invalid_frame".into());
                    return ApplyOutcome::Updated;
                }
                self.frame_error = None;
                self.decoding = true;
                self.decode_generation = self.decode_generation.wrapping_add(1);
                ApplyOutcome::DecodeFrame(raw_frame)
            }
            DeviceAction::Open | DeviceAction::Input => {
                let Some(target_id) = pending.device_id.as_deref() else {
                    return ApplyOutcome::Updated;
                };
                let ready = self
                    .selected_device()
                    .is_some_and(|d| d.id == target_id && d.can_capture());
                if ready && !self.show_list {
                    ApplyOutcome::RequestCapture {
                        device_id: target_id.to_owned(),
                        revision,
                    }
                } else {
                    ApplyOutcome::Updated
                }
            }
            DeviceAction::List
            | DeviceAction::Close
            | DeviceAction::TakeOver
            | DeviceAction::HandBack => ApplyOutcome::Updated,
        }
    }
}

impl Workbench {
    pub(crate) fn render_live_devices(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.sync_live_devices_session(window, cx);
        self.ensure_devices_text_input(window, cx);
        self.render_live_devices_view(width, height, cx)
    }

    pub(crate) fn receive_devices(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() || self.is_remote_workspace() {
            return;
        }
        let Some(current_session) = self.current_local_live_session_key().map(str::to_owned) else {
            return;
        };
        if self.active != id {
            return;
        }
        let Some(pending) = self
            .live_devices
            .take_matching_pending(id, token, &current_session)
        else {
            return;
        };

        let value = match result {
            Ok(v) => v,
            Err(code) => {
                self.live_devices.apply_error(&pending, code);
                cx.notify();
                return;
            }
        };

        let min_revision = self.live_devices.revision();
        let resp = match parse_devices_response(
            value,
            pending.action,
            &pending.session_key,
            pending.device_id.as_deref(),
            min_revision,
        ) {
            Ok(parsed) => parsed,
            Err(_) => {
                self.live_devices
                    .apply_error(&pending, "invalid_response".into());
                cx.notify();
                return;
            }
        };

        let pane_visible = self.pane == Some(Pane::Devices);
        match self
            .live_devices
            .apply_response(&pending, resp, pane_visible)
        {
            ApplyOutcome::Updated => {
                cx.notify();
            }
            ApplyOutcome::DecodeFrame(raw_frame) => {
                self.spawn_device_frame_decode(
                    pending.row_id,
                    pending.session_key,
                    pending.view_generation,
                    raw_frame,
                    cx,
                );
                cx.notify();
            }
            ApplyOutcome::RequestCapture {
                device_id,
                revision,
            } => {
                self.request_device_capture(device_id, revision, cx);
                cx.notify();
            }
        }
    }

    pub(crate) fn disconnect_devices(&mut self) {
        self.live_devices.disconnect();
    }

    pub(crate) fn clear_live_device_view(&mut self) {
        self.live_devices.clear_view();
    }

    fn sync_live_devices_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (row_id, session_key) = if self.services_ready() && !self.is_remote_workspace() {
            match self.current_local_live_session_key().map(str::to_owned) {
                Some(key) => (Some(self.active), Some(key)),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        let changed = self
            .live_devices
            .sync_binding(row_id, session_key.as_deref());
        if changed && let Some(input) = self.live_devices.text_input.as_ref() {
            input.update(cx, |state, cx| state.clean(window, cx));
        }
    }

    fn ensure_devices_text_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        let ph = t.tr("Type text to send to device…", "输入要发送到设备的文字…");
        if self.live_devices.text_input.is_none() {
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
            let sub = cx.subscribe_in(
                &ent,
                window,
                |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        if this.live_devices.input_error.is_some() {
                            this.live_devices.input_error = None;
                            cx.notify();
                        }
                    }
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        this.submit_device_text_input(window, cx);
                    }
                    _ => {}
                },
            );
            self.live_devices.text_input = Some(ent);
            self.live_devices._text_subscription = Some(sub);
            self.live_devices.last_zh = Some(t.zh);
        } else if self.live_devices.last_zh != Some(t.zh) {
            self.live_devices.last_zh = Some(t.zh);
            if let Some(ent) = self.live_devices.text_input.as_ref() {
                ent.update(cx, |state, cx| state.set_placeholder(ph, window, cx));
            }
        }
    }

    fn current_devices_target(&self) -> Option<(usize, String)> {
        if !self.services_ready() || self.is_remote_workspace() {
            return None;
        }
        let session_key = self.current_local_live_session_key()?.to_owned();
        Some((self.active, session_key))
    }

    fn dispatch_devices_request(
        &mut self,
        action: DeviceAction,
        device_id: Option<String>,
        payload: Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live_devices.is_busy() {
            return false;
        }
        let Some((row_id, session_key)) = self.current_devices_target() else {
            return false;
        };
        let _ = self
            .live_devices
            .sync_binding(Some(row_id), Some(&session_key));
        let Some(token) = self.send_service("devices", row_id, payload, cx) else {
            self.live_devices.error = Some("disconnected".into());
            cx.notify();
            return false;
        };
        self.live_devices.error = None;
        if action == DeviceAction::Capture {
            self.live_devices.frame_error = None;
        }
        self.live_devices.pending = Some(PendingRequest {
            token,
            row_id,
            session_key,
            action,
            device_id,
            view_generation: self.live_devices.view_generation,
        });
        cx.notify();
        true
    }

    pub(super) fn request_devices_list(&mut self, cx: &mut Context<Self>) {
        self.live_devices.confirm = None;
        self.live_devices.input_error = None;
        self.dispatch_devices_request(DeviceAction::List, None, build_list_request(), cx);
    }

    pub(super) fn stage_device_confirmation(
        &mut self,
        action: DeviceAction,
        device_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live_devices.is_busy() {
            return;
        }
        let Some(snapshot) = self.live_devices.snapshot.as_ref() else {
            return;
        };
        let Some(device) = snapshot.devices.iter().find(|d| d.id == device_id) else {
            return;
        };
        // Enforce server-side authority rules before staging confirmation.
        let allowed = match action {
            DeviceAction::Open => device.holder != DeviceHolder::Other,
            DeviceAction::Close => device.holder == DeviceHolder::Here,
            DeviceAction::TakeOver => {
                device.holder == DeviceHolder::Here && device.control == DeviceControl::Agent
            }
            DeviceAction::HandBack => {
                device.holder == DeviceHolder::Here && device.control == DeviceControl::You
            }
            _ => false,
        };
        if !allowed {
            return;
        }
        self.live_devices.confirm = Some(ConfirmAction {
            action,
            device_id,
            device_name: device.name.clone(),
            is_virtual_shutdown: device.kind.is_virtual()
                && device.state == protocol::DeviceState::Shutdown,
            revision: snapshot.revision,
        });
        self.live_devices.error = None;
        cx.notify();
    }

    pub(super) fn cancel_device_confirmation(&mut self, cx: &mut Context<Self>) {
        if self.live_devices.confirm.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn execute_device_confirmation(&mut self, cx: &mut Context<Self>) {
        if self.live_devices.is_busy() {
            return;
        }
        let Some(confirm) = self.live_devices.confirm.clone() else {
            return;
        };
        let Some(current_rev) = self.live_devices.revision() else {
            self.live_devices.confirm = None;
            cx.notify();
            return;
        };
        if current_rev != confirm.revision {
            self.live_devices.confirm = None;
            self.live_devices.error = Some("conflict".into());
            cx.notify();
            return;
        }
        let payload = build_confirmed_request(confirm.action, &confirm.device_id, confirm.revision);
        self.dispatch_devices_request(confirm.action, Some(confirm.device_id), payload, cx);
    }

    pub(super) fn select_held_device(&mut self, device_id: String, cx: &mut Context<Self>) {
        if self.live_devices.is_busy() {
            return;
        }
        let Some(snapshot) = self.live_devices.snapshot.as_ref() else {
            return;
        };
        let Some(device) = snapshot
            .devices
            .iter()
            .find(|d| d.id == device_id && d.holder == DeviceHolder::Here)
        else {
            return;
        };
        let should_capture = device.can_capture()
            && self
                .live_devices
                .frame
                .as_ref()
                .is_none_or(|f| f.device_id != device_id);
        let revision = snapshot.revision;
        if self.live_devices.selected_device_id.as_deref() != Some(device_id.as_str()) {
            self.live_devices.clear_frame();
            self.live_devices.selected_device_id = Some(device_id.clone());
        }
        self.live_devices.show_list = false;
        self.live_devices.confirm = None;
        self.live_devices.input_error = None;
        if should_capture {
            self.request_device_capture(device_id, revision, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn request_device_capture(
        &mut self,
        device_id: String,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        let payload = build_capture_request(&device_id, revision);
        self.dispatch_devices_request(DeviceAction::Capture, Some(device_id), payload, cx);
    }

    pub(super) fn request_selected_capture(&mut self, cx: &mut Context<Self>) {
        let Some(revision) = self.live_devices.revision() else {
            return;
        };
        let Some(device) = self.live_devices.selected_device() else {
            return;
        };
        if !device.can_capture() {
            return;
        }
        let device_id = device.id.clone();
        self.request_device_capture(device_id, revision, cx);
    }

    fn send_device_input(&mut self, input: DeviceInputPayload, cx: &mut Context<Self>) -> bool {
        if self.live_devices.is_busy() {
            return false;
        }
        let Some(revision) = self.live_devices.revision() else {
            return false;
        };
        let Some(device) = self.live_devices.selected_device() else {
            return false;
        };
        if !device.can_interact() {
            return false;
        }
        let device_id = device.id.clone();
        let Some(payload) = build_input_request(&device_id, revision, &input) else {
            return false;
        };
        self.live_devices.confirm = None;
        self.live_devices.input_error = None;
        self.dispatch_devices_request(DeviceAction::Input, Some(device_id), payload, cx)
    }

    pub(super) fn handle_device_viewport_tap(
        &mut self,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.live_devices.is_busy() {
            return;
        }
        let Some(device) = self.live_devices.selected_device() else {
            return;
        };
        let t = self.theme;
        if device.control == DeviceControl::Agent {
            self.notice(
                t.tr(
                    "Agent is controlling this device. Take over first to tap.",
                    "智能体正在控制此设备，请先接管控制后再点按。",
                ),
                cx,
            );
            return;
        }
        if !device.input {
            self.notice(
                t.tr(
                    "Direct input is unavailable on this device.",
                    "此设备暂不支持直接输入操作。",
                ),
                cx,
            );
            return;
        }
        if !device.can_interact() {
            return;
        }
        let has_matching_frame = self
            .live_devices
            .frame
            .as_ref()
            .is_some_and(|f| f.device_id == device.id);
        if !has_matching_frame {
            return;
        }
        let Some(bounds) = self.live_devices.viewport_bounds.get() else {
            return;
        };
        let Some((x, y)) = normalize_device_tap(bounds, position) else {
            return;
        };
        if self.send_device_input(DeviceInputPayload::Tap { x, y }, cx) {
            self.live_devices.last_tap = Some((x, y));
            cx.notify();
        }
    }

    pub(super) fn send_device_button(&mut self, button: DeviceButton, cx: &mut Context<Self>) {
        self.send_device_input(DeviceInputPayload::Button(button), cx);
    }

    pub(super) fn submit_device_text_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_devices.is_busy() {
            return;
        }
        let Some(input) = self.live_devices.text_input.clone() else {
            return;
        };
        if input.read(cx).is_composing() {
            return;
        }
        let Some(device) = self.live_devices.selected_device() else {
            return;
        };
        if !device.can_interact() {
            return;
        }
        let raw = input.read(cx).value().to_string();
        let validated = match validate_text_input(&raw) {
            Ok(text) => text,
            Err(err) => {
                self.live_devices.input_error = Some(err);
                cx.notify();
                return;
            }
        };
        if self.send_device_input(DeviceInputPayload::Text(validated), cx) {
            input.update(cx, |state, cx| state.clean(window, cx));
        }
    }

    fn spawn_device_frame_decode(
        &mut self,
        expected_row: usize,
        expected_session: String,
        expected_view_gen: u64,
        raw_frame: RawDeviceFrame,
        cx: &mut Context<Self>,
    ) {
        let expected_decode_gen = self.live_devices.decode_generation;
        let expected_device_id = raw_frame.device_id.clone();
        cx.spawn(async move |this, cx| {
            let decoded: Result<DecodedDeviceFrame, FrameDecodeError> = cx
                .background_executor()
                .spawn(async move { decode_png_frame(raw_frame) })
                .await;
            let _ = this.update(cx, |app, cx| {
                let still_current = app.services_ready()
                    && !app.is_remote_workspace()
                    && app.active == expected_row
                    && app.pane == Some(Pane::Devices)
                    && app.current_local_live_session_key() == Some(expected_session.as_str())
                    && app.live_devices.view_generation == expected_view_gen
                    && app.live_devices.decode_generation == expected_decode_gen
                    && app.live_devices.selected_device_id.as_deref()
                        == Some(expected_device_id.as_str())
                    && app
                        .live_devices
                        .selected_device()
                        .is_some_and(DeviceEntry::can_capture);
                if !still_current {
                    return;
                }
                app.live_devices.decoding = false;
                match decoded {
                    Ok(frame) => {
                        app.live_devices.frame = Some(frame);
                        app.live_devices.frame_error = None;
                    }
                    Err(_) => {
                        app.live_devices.frame = None;
                        app.live_devices.frame_error = Some("invalid_frame".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices_live::frame::{
        MAX_DEVICE_IMAGE_DIMENSION, MAX_DEVICE_IMAGE_PIXELS, MAX_DEVICE_PNG_BYTES,
        dims_within_limit,
    };
    use crate::devices_live::protocol::{
        DeviceKind, DevicePlatform, DeviceState, ResponseError, validate_tap,
    };
    use serde_json::json;

    // Minimal valid 1x1 RGBA PNG encoded in canonical base64.
    const TINY_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    fn sample_device(
        id: &str,
        holder: DeviceHolder,
        state: DeviceState,
        control: DeviceControl,
        problems: Vec<&str>,
    ) -> DeviceEntry {
        DeviceEntry {
            id: id.into(),
            name: "Pixel 9".into(),
            platform: DevicePlatform::Android,
            kind: DeviceKind::Emulator,
            state,
            os_version: Some("15".into()),
            holder,
            input: true,
            control,
            problems: problems.into_iter().map(str::to_owned).collect(),
        }
    }

    #[test]
    fn wire_requests_omit_session_id_and_enforce_input_bounds() {
        let list = build_list_request();
        assert_eq!(list, json!({ "action": "list" }));
        assert!(list.get("sessionId").is_none());

        let open = build_confirmed_request(DeviceAction::Open, "android:emu-1", 4);
        assert_eq!(
            open,
            json!({
                "action": "open",
                "deviceId": "android:emu-1",
                "revision": 4,
                "confirmed": true,
            })
        );
        assert!(open.get("sessionId").is_none());

        assert!(validate_tap(0.0, 1.0).is_some());
        assert!(validate_tap(-0.01, 0.5).is_none());
        assert!(validate_tap(0.5, 1.01).is_none());
        assert!(validate_tap(f64::NAN, 0.5).is_none());

        assert_eq!(validate_text_input(""), Err(TextValidationError::Empty));
        assert_eq!(
            validate_text_input("a\nb"),
            Err(TextValidationError::ControlChars)
        );
        assert_eq!(
            validate_text_input(&"x".repeat(513)),
            Err(TextValidationError::TooLong)
        );
        assert_eq!(validate_text_input(&"x".repeat(512)), Ok("x".repeat(512)));
        assert!(
            build_input_request(
                "android:emu-1",
                5,
                &DeviceInputPayload::Button(DeviceButton::Rotate),
            )
            .is_some()
        );
    }

    #[test]
    fn response_parser_rejects_mismatched_session_stale_revision_and_non_capture_frame() {
        let base = json!({
            "action": "list",
            "session": "sess-1",
            "revision": 3,
            "environment": { "android": true, "ios": false, "iosStream": false, "problems": [] },
            "devices": []
        });
        assert_eq!(
            parse_devices_response(base.clone(), DeviceAction::List, "sess-2", None, None),
            Err(ResponseError::SessionMismatch)
        );
        assert_eq!(
            parse_devices_response(base.clone(), DeviceAction::List, "sess-1", None, Some(4)),
            Err(ResponseError::StaleRevision)
        );
        let zero_rev = json!({
            "action": "list",
            "session": "sess-1",
            "revision": 0,
            "environment": { "android": true, "ios": false, "iosStream": false, "problems": [] },
            "devices": []
        });
        assert_eq!(
            parse_devices_response(zero_rev, DeviceAction::List, "sess-1", None, None),
            Err(ResponseError::StaleRevision)
        );

        let with_frame = json!({
            "action": "list",
            "session": "sess-1",
            "revision": 4,
            "environment": { "android": true, "ios": false, "iosStream": false, "problems": [] },
            "devices": [],
            "frame": { "deviceId": "android:1", "width": 1, "height": 1, "png": TINY_PNG_B64 }
        });
        assert_eq!(
            parse_devices_response(with_frame, DeviceAction::List, "sess-1", None, Some(3)),
            Err(ResponseError::UnexpectedFrame)
        );
    }

    #[test]
    fn png_decoder_enforces_bare_base64_and_size_pixel_bounds() {
        let ok = decode_png_frame(RawDeviceFrame {
            device_id: "android:1".into(),
            width: 1,
            height: 1,
            png: TINY_PNG_B64.into(),
        })
        .expect("1x1 PNG should decode");
        assert_eq!((ok.width, ok.height), (1, 1));

        let data_uri = decode_png_frame(RawDeviceFrame {
            device_id: "android:1".into(),
            width: 1,
            height: 1,
            png: format!("data:image/png;base64,{TINY_PNG_B64}"),
        });
        assert_eq!(data_uri, Err(FrameDecodeError::InvalidBase64));

        let dim_mismatch = decode_png_frame(RawDeviceFrame {
            device_id: "android:1".into(),
            width: 2,
            height: 1,
            png: TINY_PNG_B64.into(),
        });
        assert_eq!(dim_mismatch, Err(FrameDecodeError::DimensionMismatch));

        assert!(dims_within_limit(MAX_DEVICE_IMAGE_DIMENSION, 1));
        assert!(!dims_within_limit(MAX_DEVICE_IMAGE_DIMENSION + 1, 1));
        assert!(dims_within_limit(4_000, 3_000));
        assert!(!dims_within_limit(4_000, 3_001));
        assert_eq!(MAX_DEVICE_IMAGE_PIXELS, 12_000_000);
        assert_eq!(MAX_DEVICE_PNG_BYTES, 3 * 1024 * 1024);
    }

    #[test]
    fn open_and_input_trigger_capture_and_permission_or_close_clears_frame() {
        let mut state = State::default();
        state.sync_binding(Some(1), Some("sess-a"));

        // Open schedules one follow-up capture when pane is visible.
        let open_pending = PendingRequest {
            token: 10,
            row_id: 1,
            session_key: "sess-a".into(),
            action: DeviceAction::Open,
            device_id: Some("android:1".into()),
            view_generation: state.view_generation,
        };
        let open_resp = DevicesResponse {
            action: DeviceAction::Open,
            session: "sess-a".into(),
            revision: 2,
            environment: DeviceEnvironment {
                android: true,
                ios: false,
                ios_stream: false,
                problems: vec![],
            },
            devices: vec![sample_device(
                "android:1",
                DeviceHolder::Here,
                DeviceState::Booted,
                DeviceControl::Idle,
                vec![],
            )],
            frame: None,
        };
        assert_eq!(
            state.apply_response(&open_pending, open_resp, true),
            ApplyOutcome::RequestCapture {
                device_id: "android:1".into(),
                revision: 2,
            }
        );

        // Input also schedules one follow-up capture.
        let input_pending = PendingRequest {
            token: 11,
            row_id: 1,
            session_key: "sess-a".into(),
            action: DeviceAction::Input,
            device_id: Some("android:1".into()),
            view_generation: state.view_generation,
        };
        let input_resp = DevicesResponse {
            action: DeviceAction::Input,
            session: "sess-a".into(),
            revision: 3,
            environment: DeviceEnvironment {
                android: true,
                ios: false,
                ios_stream: false,
                problems: vec![],
            },
            devices: vec![sample_device(
                "android:1",
                DeviceHolder::Here,
                DeviceState::Booted,
                DeviceControl::Idle,
                vec![],
            )],
            frame: None,
        };
        assert_eq!(
            state.apply_response(&input_pending, input_resp, true),
            ApplyOutcome::RequestCapture {
                device_id: "android:1".into(),
                revision: 3,
            }
        );

        // Attach a decoded frame, then simulate holder loss -> frame clears immediately.
        state.frame = Some(
            decode_png_frame(RawDeviceFrame {
                device_id: "android:1".into(),
                width: 1,
                height: 1,
                png: TINY_PNG_B64.into(),
            })
            .unwrap(),
        );
        let list_pending = PendingRequest {
            token: 12,
            row_id: 1,
            session_key: "sess-a".into(),
            action: DeviceAction::List,
            device_id: None,
            view_generation: state.view_generation,
        };
        let revoked_resp = DevicesResponse {
            action: DeviceAction::List,
            session: "sess-a".into(),
            revision: 4,
            environment: DeviceEnvironment {
                android: true,
                ios: false,
                ios_stream: false,
                problems: vec![],
            },
            devices: vec![sample_device(
                "android:1",
                DeviceHolder::Other,
                DeviceState::Booted,
                DeviceControl::Idle,
                vec![],
            )],
            frame: None,
        };
        assert_eq!(
            state.apply_response(&list_pending, revoked_resp, true),
            ApplyOutcome::Updated
        );
        assert!(state.frame.is_none());
        assert!(state.selected_device_id.is_none());

        // Closing the pane (`clear_view`) bumps view_generation and prevents stale captures
        // from displaying after close.
        let stale_capture = PendingRequest {
            token: 13,
            row_id: 1,
            session_key: "sess-a".into(),
            action: DeviceAction::Capture,
            device_id: Some("android:1".into()),
            view_generation: state.view_generation,
        };
        state.clear_view();
        let cap_resp = DevicesResponse {
            action: DeviceAction::Capture,
            session: "sess-a".into(),
            revision: 5,
            environment: DeviceEnvironment {
                android: true,
                ios: false,
                ios_stream: false,
                problems: vec![],
            },
            devices: vec![sample_device(
                "android:1",
                DeviceHolder::Here,
                DeviceState::Booted,
                DeviceControl::Idle,
                vec![],
            )],
            frame: Some(RawDeviceFrame {
                device_id: "android:1".into(),
                width: 1,
                height: 1,
                png: TINY_PNG_B64.into(),
            }),
        };
        assert_eq!(
            state.apply_response(&stale_capture, cap_resp, true),
            ApplyOutcome::Updated
        );
        assert!(state.frame.is_none());

        // Switching sessions clears all state and bumps generations.
        let prev_view_gen = state.view_generation;
        assert!(state.sync_binding(Some(2), Some("sess-b")));
        assert!(state.snapshot.is_none());
        assert_ne!(state.view_generation, prev_view_gen);
    }
}
