//! Local live Mobile Devices pane (`service = "devices"`).
//! Restricted to started local live sessions, strictly isolated per session row,
//! with automatic device discovery (`watchList`), continuous frame streaming (`watch`/`ack`),
//! immediate one-click open/move/close/shutdown/takeOver/handBack, appearance toggling,
//! screenshot & MP4 recording saves to Downloads, off-UI-thread PNG/JPEG decoding, and
//! clean teardown on pane close, session switch, or disconnect.
mod frame;
mod protocol;
mod view;

use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, AppContext as _, Bounds, Context, Entity, Pixels, Point, Subscription, Task, Window,
};
use gpui_component::input::{InputEvent, InputState};
use serde_json::Value;

use crate::{Pane, Workbench};
use frame::{
    DecodedDeviceFrame, FrameDecodeError, clamp_device_point, decode_device_frame,
    normalize_device_tap, validate_raw_frame,
};
use protocol::{
    DeviceAction, DeviceAppearance, DeviceButton, DeviceControl, DeviceEntry, DeviceEnvironment,
    DeviceHolder, DeviceInputPayload, DevicePushEvent, DeviceRecording, DeviceScreenInfo,
    DeviceStreamState, DevicesResponse, KeyPhase, RawDeviceFrame, SavedCapture,
    TextValidationError, TouchPhase, build_ack_request, build_device_action_request,
    build_input_request, build_list_request, build_set_appearance_request,
    build_stop_recording_request, build_unwatch_list_request, build_unwatch_request,
    build_watch_list_request, parse_device_push_event, parse_devices_response, validate_text_input,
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

#[derive(Debug, PartialEq, Eq)]
enum ApplyOutcome {
    Updated,
    DecodeFrame(RawDeviceFrame),
}

#[derive(Default)]
pub(crate) struct State {
    bound_row: Option<usize>,
    bound_session: Option<String>,
    pub(super) snapshot: Option<Snapshot>,
    pub(super) selected_device_id: Option<String>,
    pub(super) show_list: bool,
    pub(super) list_watched: bool,
    pending_teardown_row: Option<usize>,
    pub(super) watched_device_id: Option<String>,
    pub(super) stream_state: Option<DeviceStreamState>,
    pub(super) stream_error: Option<String>,
    pub(super) stream_can_record: bool,
    pub(super) screen_info: Option<DeviceScreenInfo>,
    pub(super) frame: Option<DecodedDeviceFrame>,
    pub(super) frame_error: Option<String>,
    pub(super) decoding: bool,
    queued_frame: Option<RawDeviceFrame>,
    last_frame_seq: u64,
    view_generation: u64,
    decode_generation: u64,
    pub(super) pending: Vec<PendingRequest>,
    pub(super) more_open: bool,
    pub(super) appearance_device_id: Option<String>,
    pub(super) appearance_loading: bool,
    pub(super) appearance: Option<DeviceAppearance>,
    appearance_previous: Option<DeviceAppearance>,
    pub(super) recording: Option<DeviceRecording>,
    pub(super) recording_started_at: Option<Instant>,
    _recording_tick: Option<Task<()>>,
    pub(super) saved_capture: Option<SavedCapture>,
    pub(super) last_agent_act: Option<(Option<(f64, f64)>, Instant)>,
    _agent_act_fade: Option<Task<()>>,
    pub(super) opening_device_name: Option<String>,
    pub(super) error: Option<String>,
    pub(super) input_error: Option<TextValidationError>,
    pub(super) last_tap: Option<(f64, f64)>,
    _tap_fade: Option<Task<()>>,
    pointer_down: bool,
    last_drag_sent_at: Option<Instant>,
    last_held_notice_at: Option<Instant>,
    pub(super) viewport_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(super) text_input: Option<Entity<InputState>>,
    _text_subscription: Option<Subscription>,
    last_zh: Option<bool>,
}

impl State {
    pub(super) fn is_mutating(&self) -> bool {
        self.pending.iter().any(|p| p.action.is_mutating())
    }

    pub(super) fn has_pending(&self, action: DeviceAction) -> bool {
        self.pending.iter().any(|p| p.action == action)
    }

    pub(super) fn active_mutation(&self) -> Option<DeviceAction> {
        self.pending
            .iter()
            .rev()
            .find(|p| p.action.is_mutating())
            .map(|p| p.action)
    }

    pub(super) fn clear_frame(&mut self) {
        self.decode_generation = self.decode_generation.wrapping_add(1);
        self.frame = None;
        self.frame_error = None;
        self.decoding = false;
        self.queued_frame = None;
        self.last_frame_seq = 0;
        self.last_tap = None;
        self._tap_fade = None;
        self.pointer_down = false;
        self.last_drag_sent_at = None;
        self.last_held_notice_at = None;
        self.last_agent_act = None;
        self._agent_act_fade = None;
        self.viewport_bounds.set(None);
    }

    pub(super) fn clear_stream(&mut self) {
        self.watched_device_id = None;
        self.stream_state = None;
        self.stream_error = None;
        self.stream_can_record = false;
        self.screen_info = None;
        self.recording = None;
        self.recording_started_at = None;
        self._recording_tick = None;
        self.clear_frame();
    }

    pub(super) fn clear_more_menu(&mut self) {
        self.more_open = false;
        self.appearance_device_id = None;
        self.appearance_loading = false;
        self.appearance = None;
        self.appearance_previous = None;
    }

    /// Immediately stops displaying any frame, invalidates in-flight decodes, and marks the
    /// active row for host `unwatch` / `unwatchList` teardown on the next `cx` opportunity.
    pub(crate) fn clear_view(&mut self) {
        self.view_generation = self.view_generation.wrapping_add(1);
        if (self.list_watched || self.watched_device_id.is_some())
            && let Some(row) = self.bound_row
        {
            self.pending_teardown_row = Some(row);
        }
        self.list_watched = false;
        self.clear_stream();
        self.clear_more_menu();
    }

    pub(crate) fn disconnect(&mut self) {
        self.view_generation = self.view_generation.wrapping_add(1);
        self.decode_generation = self.decode_generation.wrapping_add(1);
        self.bound_row = None;
        self.bound_session = None;
        self.snapshot = None;
        self.selected_device_id = None;
        self.show_list = false;
        self.list_watched = false;
        self.pending_teardown_row = None;
        self.clear_stream();
        self.clear_more_menu();
        self.pending.clear();
        self.opening_device_name = None;
        self.saved_capture = None;
        self.error = None;
        self.input_error = None;
        self.text_input = None;
        self._text_subscription = None;
        self.last_zh = None;
    }

    /// Resets session-scoped device data whenever the active row or local session changes.
    /// Returns `(changed, previous_row_to_teardown)`.
    pub(super) fn sync_binding(
        &mut self,
        row_id: Option<usize>,
        session_key: Option<&str>,
    ) -> (bool, Option<usize>) {
        if self.bound_row == row_id && self.bound_session.as_deref() == session_key {
            return (false, None);
        }
        let teardown = if self.list_watched || self.watched_device_id.is_some() {
            self.bound_row
        } else {
            self.pending_teardown_row.take()
        };
        self.view_generation = self.view_generation.wrapping_add(1);
        self.decode_generation = self.decode_generation.wrapping_add(1);
        self.bound_row = row_id;
        self.bound_session = session_key.map(str::to_owned);
        self.snapshot = None;
        self.selected_device_id = None;
        self.show_list = false;
        self.list_watched = false;
        self.pending_teardown_row = None;
        self.clear_stream();
        self.clear_more_menu();
        self.pending.clear();
        self.opening_device_name = None;
        self.saved_capture = None;
        self.error = None;
        self.input_error = None;
        (true, teardown)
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

    pub(super) fn recording_elapsed_label(&self) -> Option<String> {
        self.recording.as_ref()?;
        let secs = self
            .recording_started_at
            .map_or(0, |started| started.elapsed().as_secs());
        Some(format!("{}:{:02}", secs / 60, secs % 60))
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
        let pos = self.pending.iter().position(|p| {
            p.token == token
                && p.row_id == row_id
                && p.session_key == current_session
                && self.bound_row == Some(row_id)
                && self.bound_session.as_deref() == Some(current_session)
        })?;
        Some(self.pending.remove(pos))
    }

    fn apply_error(&mut self, pending: &PendingRequest, code: String) {
        if matches!(
            pending.action,
            DeviceAction::Ack | DeviceAction::Unwatch | DeviceAction::UnwatchList
        ) {
            return;
        }
        if pending.action == DeviceAction::Appearance {
            if self.appearance_device_id.as_deref() == pending.device_id.as_deref() {
                self.appearance_loading = false;
                self.appearance = None;
            }
            return;
        }
        if pending.action == DeviceAction::SetAppearance {
            if self.appearance_device_id.as_deref() == pending.device_id.as_deref()
                && let Some(prev) = self.appearance_previous.take()
            {
                self.appearance = Some(prev);
            }
            self.error = Some(code);
            return;
        }
        if pending.action == DeviceAction::Open {
            self.opening_device_name = None;
        }
        if pending.action == DeviceAction::Watch {
            self.stream_state = Some(DeviceStreamState::Error);
            self.stream_error = Some(code);
            self.stream_can_record = false;
            return;
        }
        if matches!(
            code.as_str(),
            "operation_restricted"
                | "not_found"
                | "conflict"
                | "session_not_started"
                | "session_closed"
                | "disconnected"
        ) {
            self.clear_stream();
            self.clear_more_menu();
        }
        if pending.action == DeviceAction::Capture {
            self.frame_error = Some(code);
        } else {
            self.error = Some(code);
        }
    }

    fn reconcile_selection(&mut self) {
        let selected_valid_here = self
            .selected_device()
            .is_some_and(|dev| dev.holder == DeviceHolder::Here);
        if !selected_valid_here {
            self.clear_stream();
            self.clear_more_menu();
            self.selected_device_id = self
                .snapshot
                .as_ref()
                .and_then(|s| s.devices.iter().find(|d| d.holder == DeviceHolder::Here))
                .map(|d| d.id.clone());
        } else if !self.selected_device().is_some_and(DeviceEntry::can_capture) {
            self.clear_stream();
            if self.more_open {
                self.appearance = None;
                self.appearance_loading = false;
            }
        }

        if let Some(existing_frame) = self.frame.as_ref()
            && self.selected_device_id.as_deref() != Some(existing_frame.device_id.as_str())
        {
            self.clear_frame();
        }
    }

    fn apply_snapshot(
        &mut self,
        revision: u64,
        environment: DeviceEnvironment,
        devices: Vec<DeviceEntry>,
    ) {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| revision < s.revision)
        {
            return;
        }
        self.snapshot = Some(Snapshot {
            revision,
            environment,
            devices,
        });
        self.reconcile_selection();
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
            target_device_id,
            appearance,
            stream,
            recording,
            saved_capture,
            ..
        } = resp;

        if matches!(
            action,
            DeviceAction::Ack | DeviceAction::Unwatch | DeviceAction::UnwatchList
        ) {
            return ApplyOutcome::Updated;
        }

        if (!action.keeps_revision()
            && self.snapshot.as_ref().is_none_or(|s| revision > s.revision))
            || self.snapshot.is_none()
        {
            self.snapshot = Some(Snapshot {
                revision,
                environment,
                devices,
            });
        }

        if action == DeviceAction::Open {
            self.opening_device_name = None;
        }

        self.error = None;
        self.input_error = None;

        if action == DeviceAction::WatchList {
            self.list_watched = true;
        }

        if matches!(action, DeviceAction::Open | DeviceAction::Move) {
            let opened_id = target_device_id.as_deref().or(pending.device_id.as_deref());
            if let Some(opened_id) = opened_id
                && self.snapshot.as_ref().is_some_and(|s| {
                    s.devices
                        .iter()
                        .any(|d| d.id == opened_id && d.holder == DeviceHolder::Here)
                })
            {
                if self.selected_device_id.as_deref() != Some(opened_id) {
                    self.clear_stream();
                    self.clear_more_menu();
                    self.selected_device_id = Some(opened_id.to_owned());
                }
                self.show_list = false;
            }
        }

        if action == DeviceAction::Close
            && pending.device_id.as_deref() == self.selected_device_id.as_deref()
        {
            self.clear_stream();
            self.clear_more_menu();
            self.selected_device_id = None;
        }

        if action == DeviceAction::Shutdown {
            self.clear_stream();
            self.clear_more_menu();
            if let Some(next_id) = target_device_id.as_deref() {
                self.selected_device_id = Some(next_id.to_owned());
            }
        }

        if action == DeviceAction::Appearance {
            let target = target_device_id.as_deref().or(pending.device_id.as_deref());
            if self.appearance_device_id.as_deref() == target {
                self.appearance_loading = false;
                self.appearance = appearance;
            }
            return ApplyOutcome::Updated;
        }

        if action == DeviceAction::SetAppearance {
            let target = target_device_id.as_deref().or(pending.device_id.as_deref());
            if self.appearance_device_id.as_deref() == target {
                self.appearance_loading = false;
                self.appearance = appearance;
                self.appearance_previous = None;
            }
            return ApplyOutcome::Updated;
        }

        if let Some(cap) = saved_capture {
            self.saved_capture = Some(cap);
        }

        if matches!(
            action,
            DeviceAction::StartRecording | DeviceAction::StopRecording
        ) {
            if let Some(rec) = recording {
                self.recording = Some(rec);
                self.recording_started_at = Some(Instant::now());
            } else {
                self.recording = None;
                self.recording_started_at = None;
                self._recording_tick = None;
            }
        }

        if let Some(st) = stream
            && self.selected_device_id.as_deref() == Some(st.device_id.as_str())
        {
            self.watched_device_id = Some(st.device_id);
            self.stream_state = Some(st.state);
            self.stream_error = st.error;
            self.stream_can_record = st.can_record;
            if let Some(info) = st.screen {
                self.screen_info = Some(info);
            }
        }

        self.reconcile_selection();

        let same_view = pane_visible && self.view_generation == pending.view_generation;
        if !same_view {
            if action == DeviceAction::Capture {
                self.clear_frame();
            }
            return ApplyOutcome::Updated;
        }

        if action == DeviceAction::Capture {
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
            return ApplyOutcome::DecodeFrame(raw_frame);
        }

        ApplyOutcome::Updated
    }
}

impl Workbench {
    pub(crate) fn launcher_missing_sdk(&self) -> bool {
        let state = &self.live_devices;
        state.bound_row == Some(self.active)
            && state.bound_session.as_deref() == self.current_local_live_session_key()
            && state.snapshot.as_ref().is_some_and(|snapshot| {
                !snapshot.environment.android
                    && !snapshot.environment.ios
                    && !snapshot
                        .devices
                        .iter()
                        .any(|d| d.holder == DeviceHolder::Here)
            })
    }

    // A one-shot list checks SDK availability without subscribing to streams.
    pub(crate) fn probe_launcher_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.current_devices_target().is_none() || self.sessions[self.active].messages.is_empty()
        {
            return;
        }
        self.sync_live_devices_session(window, cx);
        if !self.live_devices.has_pending(DeviceAction::List) && !self.live_devices.list_watched {
            self.dispatch_devices_request_inner(
                DeviceAction::List,
                None,
                build_list_request(),
                false,
                cx,
            );
        }
    }

    pub(crate) fn render_live_devices(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.sync_live_devices_session(window, cx);
        self.flush_pending_device_teardown(cx);
        self.ensure_devices_watching(false, cx);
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
        self.flush_pending_device_teardown(cx);

        // Push event (`token == 0`): auto-discovery, live stream status, frames, agent acts.
        if token == 0 {
            if self.pane != Some(Pane::Devices) || self.active != id {
                // Pane was closed or switched away: ensure host stops streaming/polling this row.
                let _ = self.send_service("devices", id, build_unwatch_request(None), cx);
                let _ = self.send_service("devices", id, build_unwatch_list_request(), cx);
                return;
            }
            let Ok(value) = result else {
                return;
            };
            let Some(current_session) = self.current_local_live_session_key().map(str::to_owned)
            else {
                return;
            };
            let Some(push) = parse_device_push_event(value, &current_session) else {
                return;
            };
            self.apply_device_push(id, current_session, push, cx);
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
        let started_recording =
            pending.action == DeviceAction::StartRecording && resp.recording.is_some();
        let outcome = self
            .live_devices
            .apply_response(&pending, resp, pane_visible);
        if started_recording {
            self.start_recording_timer(cx);
        }
        match outcome {
            ApplyOutcome::Updated => {
                if pane_visible {
                    self.ensure_devices_watching(true, cx);
                }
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
        }
    }

    pub(crate) fn disconnect_devices(&mut self) {
        self.live_devices.disconnect();
    }

    /// Immediately clears the local view and sends `unwatch` / `unwatchList` when leaving
    /// the chat session (page switch, session switch, or opening Settings).
    pub(crate) fn leave_live_devices(&mut self, cx: &mut Context<Self>) {
        self.live_devices.clear_view();
        self.flush_pending_device_teardown(cx);
    }

    fn flush_pending_device_teardown(&mut self, cx: &mut Context<Self>) {
        let Some(row_id) = self.live_devices.pending_teardown_row.take() else {
            return;
        };
        if !self.services_ready() || self.is_remote_workspace() {
            return;
        }
        let _ = self.send_service("devices", row_id, build_unwatch_request(None), cx);
        let _ = self.send_service("devices", row_id, build_unwatch_list_request(), cx);
    }

    fn apply_device_push(
        &mut self,
        row_id: usize,
        session_key: String,
        event: DevicePushEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            DevicePushEvent::Changed {
                revision,
                environment,
                devices,
            } => {
                self.live_devices
                    .apply_snapshot(revision, environment, devices);
                self.ensure_devices_watching(true, cx);
                cx.notify();
            }
            DevicePushEvent::Opened {
                revision,
                device_id,
                environment,
                devices,
            } => {
                self.live_devices
                    .apply_snapshot(revision, environment, devices);
                if self.live_devices.selected_device_id.as_deref() != Some(device_id.as_str()) {
                    self.live_devices.clear_stream();
                    self.live_devices.clear_more_menu();
                    self.live_devices.selected_device_id = Some(device_id);
                }
                self.live_devices.show_list = false;
                self.ensure_devices_watching(true, cx);
                cx.notify();
            }
            DevicePushEvent::Stream(stream) => {
                if self.live_devices.selected_device_id.as_deref()
                    != Some(stream.device_id.as_str())
                {
                    return;
                }
                self.live_devices.watched_device_id = Some(stream.device_id);
                self.live_devices.stream_state = Some(stream.state);
                self.live_devices.stream_error = stream.error;
                self.live_devices.stream_can_record = stream.can_record;
                if let Some(info) = stream.screen {
                    self.live_devices.screen_info = Some(info);
                }
                cx.notify();
            }
            DevicePushEvent::Screen { device_id, screen } => {
                if self.live_devices.selected_device_id.as_deref() != Some(device_id.as_str()) {
                    return;
                }
                self.live_devices.screen_info = Some(screen);
                cx.notify();
            }
            DevicePushEvent::Frame(raw_frame) => {
                let matches_selected = self
                    .live_devices
                    .selected_device()
                    .is_some_and(|d| d.id == raw_frame.device_id && d.can_capture());
                if !matches_selected || self.live_devices.show_list {
                    return;
                }
                if let Some(seq) = raw_frame.seq
                    && seq <= self.live_devices.last_frame_seq
                {
                    return;
                }
                if validate_raw_frame(&raw_frame).is_err() {
                    return;
                }
                if self.live_devices.decoding {
                    // Latest-wins 1-slot queue so fast streams never back up the background pool.
                    self.live_devices.queued_frame = Some(raw_frame);
                    return;
                }
                self.live_devices.frame_error = None;
                self.live_devices.decoding = true;
                self.live_devices.decode_generation =
                    self.live_devices.decode_generation.wrapping_add(1);
                let view_gen = self.live_devices.view_generation;
                self.spawn_device_frame_decode(row_id, session_key, view_gen, raw_frame, cx);
            }
            DevicePushEvent::Act { device_id, at } => {
                if self.live_devices.selected_device_id.as_deref() != Some(device_id.as_str()) {
                    return;
                }
                self.live_devices.last_agent_act = Some((at, Instant::now()));
                self.schedule_agent_act_fade(cx);
                cx.notify();
            }
            DevicePushEvent::Recording(recording) => {
                if let Some(rec) = recording {
                    self.live_devices.recording = Some(rec);
                    if self.live_devices.recording_started_at.is_none() {
                        self.live_devices.recording_started_at = Some(Instant::now());
                        self.start_recording_timer(cx);
                    }
                } else {
                    self.live_devices.recording = None;
                    self.live_devices.recording_started_at = None;
                    self.live_devices._recording_tick = None;
                }
                cx.notify();
            }
        }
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
        let (changed, teardown_row) = self
            .live_devices
            .sync_binding(row_id, session_key.as_deref());
        if let Some(old_row) = teardown_row
            && self.services_ready()
            && !self.is_remote_workspace()
        {
            let _ = self.send_service("devices", old_row, build_unwatch_request(None), cx);
            let _ = self.send_service("devices", old_row, build_unwatch_list_request(), cx);
        }
        if changed && let Some(input) = self.live_devices.text_input.as_ref() {
            input.update(cx, |state, cx| state.clean(window, cx));
        }
    }

    fn ensure_devices_watching(&mut self, notify: bool, cx: &mut Context<Self>) {
        if self.pane != Some(Pane::Devices) {
            return;
        }
        let Some((row_id, _)) = self.current_devices_target() else {
            return;
        };

        if !self.live_devices.list_watched
            && !self.live_devices.has_pending(DeviceAction::WatchList)
        {
            self.dispatch_devices_request_inner(
                DeviceAction::WatchList,
                None,
                build_watch_list_request(),
                notify,
                cx,
            );
        }

        let desired_watch = if self.live_devices.show_list {
            None
        } else {
            self.live_devices
                .selected_device()
                .filter(|d| d.can_capture())
                .map(|d| d.id.clone())
        };

        if let Some(target_id) = desired_watch {
            let already_watching =
                self.live_devices.watched_device_id.as_deref() == Some(target_id.as_str());
            let watch_failed = matches!(
                self.live_devices.stream_state,
                Some(DeviceStreamState::Error | DeviceStreamState::Stopped)
            );
            let pending_watch = self.live_devices.pending.iter().any(|p| {
                p.action == DeviceAction::Watch
                    && p.device_id.as_deref() == Some(target_id.as_str())
            });
            if !already_watching
                && !watch_failed
                && !pending_watch
                && let Some(revision) = self.live_devices.revision()
            {
                self.live_devices.stream_state = Some(DeviceStreamState::Starting);
                self.live_devices.stream_error = None;
                self.live_devices.stream_can_record = false;
                let payload =
                    build_device_action_request(DeviceAction::Watch, &target_id, revision);
                self.dispatch_devices_request_inner(
                    DeviceAction::Watch,
                    Some(target_id),
                    payload,
                    notify,
                    cx,
                );
            }
        } else if let Some(prev_id) = self.live_devices.watched_device_id.take() {
            self.live_devices.clear_stream();
            let _ = self.send_service("devices", row_id, build_unwatch_request(Some(&prev_id)), cx);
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
        self.dispatch_devices_request_inner(action, device_id, payload, true, cx)
    }

    fn dispatch_devices_request_inner(
        &mut self,
        action: DeviceAction,
        device_id: Option<String>,
        payload: Value,
        notify: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if action.is_mutating() && self.live_devices.is_mutating() {
            return false;
        }
        let Some((row_id, session_key)) = self.current_devices_target() else {
            return false;
        };
        let _ = self
            .live_devices
            .sync_binding(Some(row_id), Some(&session_key));
        let Some(token) = self.send_service("devices", row_id, payload, cx) else {
            if !matches!(
                action,
                DeviceAction::Ack | DeviceAction::Unwatch | DeviceAction::UnwatchList
            ) {
                self.live_devices.error = Some("disconnected".into());
                if notify {
                    cx.notify();
                }
            }
            return false;
        };
        if !matches!(
            action,
            DeviceAction::Ack | DeviceAction::Unwatch | DeviceAction::UnwatchList
        ) {
            self.live_devices.error = None;
        }
        if action == DeviceAction::Capture {
            self.live_devices.frame_error = None;
        }
        self.live_devices.pending.push(PendingRequest {
            token,
            row_id,
            session_key,
            action,
            device_id,
            view_generation: self.live_devices.view_generation,
        });
        if notify {
            cx.notify();
        }
        true
    }

    pub(super) fn request_devices_list(&mut self, cx: &mut Context<Self>) {
        self.live_devices.input_error = None;
        self.live_devices.clear_more_menu();
        self.dispatch_devices_request(DeviceAction::List, None, build_list_request(), cx);
    }

    pub(super) fn open_device(&mut self, device_id: String, cx: &mut Context<Self>) {
        let Some(revision) = self.live_devices.revision() else {
            return;
        };
        let device_name = self
            .live_devices
            .snapshot
            .as_ref()
            .and_then(|s| s.devices.iter().find(|d| d.id == device_id))
            .map(|d| d.name.clone());
        let payload = build_device_action_request(DeviceAction::Open, &device_id, revision);
        self.live_devices.clear_more_menu();
        if self.dispatch_devices_request(DeviceAction::Open, Some(device_id), payload, cx) {
            self.live_devices.opening_device_name = device_name;
        }
    }

    pub(super) fn move_device(&mut self, device_id: String, cx: &mut Context<Self>) {
        let Some(revision) = self.live_devices.revision() else {
            return;
        };
        let payload = build_device_action_request(DeviceAction::Move, &device_id, revision);
        self.live_devices.clear_more_menu();
        self.dispatch_devices_request(DeviceAction::Move, Some(device_id), payload, cx);
    }

    pub(super) fn close_device(&mut self, device_id: String, cx: &mut Context<Self>) {
        let Some(revision) = self.live_devices.revision() else {
            return;
        };
        let payload = build_device_action_request(DeviceAction::Close, &device_id, revision);
        self.live_devices.clear_more_menu();
        self.dispatch_devices_request(DeviceAction::Close, Some(device_id), payload, cx);
    }

    pub(super) fn shutdown_device(&mut self, device_id: String, cx: &mut Context<Self>) {
        let Some(revision) = self.live_devices.revision() else {
            return;
        };
        let payload = build_device_action_request(DeviceAction::Shutdown, &device_id, revision);
        self.live_devices.clear_more_menu();
        self.dispatch_devices_request(DeviceAction::Shutdown, Some(device_id), payload, cx);
    }

    pub(super) fn take_over_device(&mut self, device_id: String, cx: &mut Context<Self>) {
        let Some(revision) = self.live_devices.revision() else {
            return;
        };
        let payload = build_device_action_request(DeviceAction::TakeOver, &device_id, revision);
        self.dispatch_devices_request(DeviceAction::TakeOver, Some(device_id), payload, cx);
    }

    pub(super) fn hand_back_device(&mut self, device_id: String, cx: &mut Context<Self>) {
        let Some(revision) = self.live_devices.revision() else {
            return;
        };
        let payload = build_device_action_request(DeviceAction::HandBack, &device_id, revision);
        self.dispatch_devices_request(DeviceAction::HandBack, Some(device_id), payload, cx);
    }

    pub(super) fn toggle_device_more_menu(&mut self, cx: &mut Context<Self>) {
        if self.live_devices.more_open {
            self.live_devices.clear_more_menu();
            cx.notify();
            return;
        }
        let Some(revision) = self.live_devices.revision() else {
            return;
        };
        let Some(device) = self.live_devices.selected_device().cloned() else {
            return;
        };
        self.live_devices.more_open = true;
        self.live_devices.appearance_device_id = Some(device.id.clone());
        self.live_devices.appearance = None;
        self.live_devices.appearance_previous = None;
        if device.can_capture() {
            self.live_devices.appearance_loading = true;
            let payload =
                build_device_action_request(DeviceAction::Appearance, &device.id, revision);
            self.dispatch_devices_request(DeviceAction::Appearance, Some(device.id), payload, cx);
        } else {
            self.live_devices.appearance_loading = false;
            cx.notify();
        }
    }

    pub(super) fn set_device_appearance(&mut self, next: DeviceAppearance, cx: &mut Context<Self>) {
        let Some(revision) = self.live_devices.revision() else {
            return;
        };
        let Some(device) = self.live_devices.selected_device().cloned() else {
            return;
        };
        if !device.can_capture() || self.live_devices.appearance.is_none() {
            return;
        }
        if self.live_devices.appearance == Some(next) {
            return;
        }
        self.live_devices.appearance_previous = self.live_devices.appearance;
        self.live_devices.appearance = Some(next);
        self.live_devices.appearance_device_id = Some(device.id.clone());
        let payload = build_set_appearance_request(&device.id, revision, next);
        self.dispatch_devices_request(DeviceAction::SetAppearance, Some(device.id), payload, cx);
    }

    pub(super) fn save_device_screenshot(&mut self, cx: &mut Context<Self>) {
        let Some(revision) = self.live_devices.revision() else {
            return;
        };
        let Some(device) = self.live_devices.selected_device().cloned() else {
            return;
        };
        if !device.can_capture() {
            return;
        }
        let payload =
            build_device_action_request(DeviceAction::SaveScreenshot, &device.id, revision);
        self.dispatch_devices_request(DeviceAction::SaveScreenshot, Some(device.id), payload, cx);
    }

    pub(super) fn start_device_recording(&mut self, cx: &mut Context<Self>) {
        let Some(revision) = self.live_devices.revision() else {
            return;
        };
        let Some(device) = self.live_devices.selected_device().cloned() else {
            return;
        };
        if !device.can_capture() || !self.live_devices.stream_can_record {
            return;
        }
        let payload =
            build_device_action_request(DeviceAction::StartRecording, &device.id, revision);
        self.dispatch_devices_request(DeviceAction::StartRecording, Some(device.id), payload, cx);
    }

    pub(super) fn stop_device_recording(&mut self, cx: &mut Context<Self>) {
        let device_id = self
            .live_devices
            .recording
            .as_ref()
            .map(|r| r.device_id.clone());
        let payload = build_stop_recording_request(device_id.as_deref());
        self.dispatch_devices_request(DeviceAction::StopRecording, device_id, payload, cx);
    }

    fn start_recording_timer(&mut self, cx: &mut Context<Self>) {
        self.live_devices._recording_tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep_going = this
                    .update(cx, |app, cx| {
                        if app.live_devices.recording.is_none() {
                            app.live_devices._recording_tick = None;
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    pub(super) fn reconnect_device_stream(&mut self, cx: &mut Context<Self>) {
        let Some(revision) = self.live_devices.revision() else {
            return;
        };
        let Some(device) = self.live_devices.selected_device().cloned() else {
            return;
        };
        if !device.can_capture() {
            return;
        }
        self.live_devices.watched_device_id = None;
        self.live_devices.stream_state = Some(DeviceStreamState::Starting);
        self.live_devices.stream_error = None;
        self.live_devices.stream_can_record = false;
        let payload = build_device_action_request(DeviceAction::Watch, &device.id, revision);
        self.dispatch_devices_request(DeviceAction::Watch, Some(device.id), payload, cx);
    }

    pub(super) fn reveal_saved_capture(&mut self, cx: &mut Context<Self>) {
        if let Some(cap) = self.live_devices.saved_capture.as_ref() {
            cx.reveal_path(&PathBuf::from(&cap.path));
        }
    }

    pub(super) fn dismiss_saved_capture(&mut self, cx: &mut Context<Self>) {
        if self.live_devices.saved_capture.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn show_device_list(&mut self, cx: &mut Context<Self>) {
        self.live_devices.show_list = true;
        self.live_devices.clear_more_menu();
        if let Some(prev_id) = self.live_devices.watched_device_id.take() {
            self.live_devices.clear_stream();
            if let Some((row_id, _)) = self.current_devices_target() {
                let _ =
                    self.send_service("devices", row_id, build_unwatch_request(Some(&prev_id)), cx);
            }
        }
        cx.notify();
    }

    pub(super) fn select_held_device(&mut self, device_id: String, cx: &mut Context<Self>) {
        if self.live_devices.is_mutating() {
            return;
        }
        let Some(snapshot) = self.live_devices.snapshot.as_ref() else {
            return;
        };
        if !snapshot
            .devices
            .iter()
            .any(|d| d.id == device_id && d.holder == DeviceHolder::Here)
        {
            return;
        }
        if self.live_devices.selected_device_id.as_deref() != Some(device_id.as_str()) {
            if let Some(prev_id) = self.live_devices.watched_device_id.take()
                && let Some((row_id, _)) = self.current_devices_target()
            {
                let _ =
                    self.send_service("devices", row_id, build_unwatch_request(Some(&prev_id)), cx);
            }
            self.live_devices.clear_stream();
            self.live_devices.clear_more_menu();
            self.live_devices.selected_device_id = Some(device_id);
        }
        self.live_devices.show_list = false;
        self.live_devices.input_error = None;
        self.ensure_devices_watching(true, cx);
        cx.notify();
    }

    fn send_device_input(&mut self, input: DeviceInputPayload, cx: &mut Context<Self>) -> bool {
        if self.live_devices.is_mutating() {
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
        self.live_devices.input_error = None;
        self.dispatch_devices_request(DeviceAction::Input, Some(device_id), payload, cx)
    }

    pub(super) fn handle_device_pointer_down(
        &mut self,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.live_devices.is_mutating() {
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
        if self.send_device_input(
            DeviceInputPayload::Touch {
                phase: TouchPhase::Begin,
                x,
                y,
            },
            cx,
        ) {
            self.live_devices.pointer_down = true;
            self.live_devices.last_tap = Some((x, y));
            self.live_devices.last_drag_sent_at = Some(Instant::now());
            cx.notify();
        }
    }

    pub(super) fn handle_device_pointer_move(
        &mut self,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !self.live_devices.pointer_down || self.live_devices.is_mutating() {
            return;
        }
        if self
            .live_devices
            .last_drag_sent_at
            .is_some_and(|last| last.elapsed() < Duration::from_millis(32))
        {
            return;
        }
        let Some(bounds) = self.live_devices.viewport_bounds.get() else {
            return;
        };
        let Some((x, y)) = clamp_device_point(bounds, position) else {
            return;
        };
        if self.send_device_input(
            DeviceInputPayload::Touch {
                phase: TouchPhase::Move,
                x,
                y,
            },
            cx,
        ) {
            self.live_devices.last_tap = Some((x, y));
            self.live_devices.last_drag_sent_at = Some(Instant::now());
        }
    }

    fn schedule_tap_fade(&mut self, cx: &mut Context<Self>) {
        self.live_devices._tap_fade = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(900))
                .await;
            let _ = this.update(cx, |app, cx| {
                if !app.live_devices.pointer_down && app.live_devices.last_tap.take().is_some() {
                    app.live_devices._tap_fade = None;
                    cx.notify();
                }
            });
        }));
    }

    fn schedule_agent_act_fade(&mut self, cx: &mut Context<Self>) {
        self.live_devices._agent_act_fade = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let _ = this.update(cx, |app, cx| {
                if app
                    .live_devices
                    .last_agent_act
                    .is_some_and(|(_, at)| at.elapsed() >= Duration::from_secs(3))
                {
                    app.live_devices.last_agent_act = None;
                    app.live_devices._agent_act_fade = None;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn handle_device_pointer_up(
        &mut self,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !self.live_devices.pointer_down {
            return;
        }
        self.live_devices.pointer_down = false;
        self.live_devices.last_drag_sent_at = None;
        let Some(bounds) = self.live_devices.viewport_bounds.get() else {
            return;
        };
        let Some((x, y)) = clamp_device_point(bounds, position) else {
            return;
        };
        if self.send_device_input(
            DeviceInputPayload::Touch {
                phase: TouchPhase::End,
                x,
                y,
            },
            cx,
        ) {
            self.live_devices.last_tap = Some((x, y));
            self.schedule_tap_fade(cx);
            cx.notify();
        }
    }

    pub(super) fn handle_device_viewport_scroll(
        &mut self,
        position: Point<Pixels>,
        dx: f32,
        dy: f32,
        cx: &mut Context<Self>,
    ) {
        if self.live_devices.is_mutating() || (dx == 0.0 && dy == 0.0) {
            return;
        }
        let Some(device) = self.live_devices.selected_device() else {
            return;
        };
        if device.control == DeviceControl::Agent {
            let should_notify = self
                .live_devices
                .last_held_notice_at
                .is_none_or(|last| last.elapsed() >= Duration::from_secs(2));
            if should_notify {
                self.live_devices.last_held_notice_at = Some(Instant::now());
                let t = self.theme;
                self.notice(
                    t.tr(
                        "Agent is controlling this device. Take over first to scroll.",
                        "智能体正在控制此设备，请先接管控制后再滚动。",
                    ),
                    cx,
                );
            }
            return;
        }
        if !device.can_interact() {
            return;
        }
        let Some(bounds) = self.live_devices.viewport_bounds.get() else {
            return;
        };
        let Some((x, y)) = normalize_device_tap(bounds, position) else {
            return;
        };
        self.send_device_input(
            DeviceInputPayload::Scroll {
                x,
                y,
                dx: f64::from(dx),
                dy: f64::from(dy),
            },
            cx,
        );
    }

    pub(super) fn send_device_button(&mut self, button: DeviceButton, cx: &mut Context<Self>) {
        self.send_device_input(DeviceInputPayload::Button(button), cx);
    }

    pub(super) fn send_device_key(&mut self, code: &'static str, cx: &mut Context<Self>) {
        if self.send_device_input(
            DeviceInputPayload::Key {
                phase: KeyPhase::Down,
                code,
            },
            cx,
        ) {
            self.send_device_input(
                DeviceInputPayload::Key {
                    phase: KeyPhase::Up,
                    code,
                },
                cx,
            );
        }
    }

    pub(super) fn submit_device_text_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_devices.is_mutating() {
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
        let raw_seq = raw_frame.seq;
        cx.spawn(async move |this, cx| {
            let decoded: Result<DecodedDeviceFrame, FrameDecodeError> = cx
                .background_executor()
                .spawn(async move { decode_device_frame(raw_frame) })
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
                let ack_seq = match decoded {
                    Ok(frame) => {
                        let seq = frame.seq.or(raw_seq);
                        app.live_devices.frame = Some(frame);
                        app.live_devices.frame_error = None;
                        if app.live_devices.stream_state == Some(DeviceStreamState::Starting) {
                            app.live_devices.stream_state = Some(DeviceStreamState::Live);
                        }
                        seq
                    }
                    Err(_) => {
                        if app.live_devices.frame.is_none() {
                            app.live_devices.frame_error = Some("invalid_frame".into());
                        }
                        // Acknowledge malformed frames too so host backpressure does not stall.
                        raw_seq
                    }
                };
                if let Some(seq) = ack_seq {
                    app.live_devices.last_frame_seq = app.live_devices.last_frame_seq.max(seq);
                    let payload = build_ack_request(&expected_device_id, seq);
                    let _ = app.send_service("devices", expected_row, payload, cx);
                }
                if let Some(next_raw) = app.live_devices.queued_frame.take()
                    && next_raw.device_id == expected_device_id
                {
                    app.live_devices.decoding = true;
                    app.live_devices.decode_generation =
                        app.live_devices.decode_generation.wrapping_add(1);
                    app.spawn_device_frame_decode(
                        expected_row,
                        expected_session,
                        expected_view_gen,
                        next_raw,
                        cx,
                    );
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
        DeviceKind, DevicePlatform, DeviceState, FrameFormat, ResponseError, validate_tap,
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
            holder_title: None,
            holder_status: None,
            booted_by_host: true,
            input: true,
            control,
            agent_name: None,
            problems: problems.into_iter().map(str::to_owned).collect(),
        }
    }

    #[test]
    fn wire_requests_omit_session_id_and_confirmed_and_enforce_input_bounds() {
        let list = build_list_request();
        assert_eq!(list, json!({ "action": "list" }));
        assert!(list.get("sessionId").is_none());

        assert_eq!(build_watch_list_request(), json!({ "action": "watchList" }));
        assert_eq!(
            build_unwatch_list_request(),
            json!({ "action": "unwatchList" })
        );

        for action in [
            DeviceAction::Open,
            DeviceAction::Move,
            DeviceAction::Close,
            DeviceAction::Shutdown,
            DeviceAction::TakeOver,
            DeviceAction::HandBack,
            DeviceAction::Watch,
            DeviceAction::Appearance,
            DeviceAction::SaveScreenshot,
            DeviceAction::StartRecording,
        ] {
            let req = build_device_action_request(action, "dev_111122223333", 4);
            assert_eq!(req["action"], action.as_str());
            assert_eq!(req["deviceId"], "dev_111122223333");
            assert_eq!(req["revision"], 4);
            assert!(req.get("confirmed").is_none());
            assert!(req.get("sessionId").is_none());
        }

        assert_eq!(
            build_set_appearance_request("dev_111122223333", 5, DeviceAppearance::Dark),
            json!({
                "action": "setAppearance",
                "deviceId": "dev_111122223333",
                "revision": 5,
                "appearance": "dark",
            })
        );
        assert_eq!(
            build_ack_request("dev_111122223333", 9),
            json!({ "action": "ack", "deviceId": "dev_111122223333", "seq": 9 })
        );
        assert_eq!(
            build_device_action_request(DeviceAction::Capture, "dev_111122223333", 5),
            json!({ "action": "capture", "deviceId": "dev_111122223333", "revision": 5 })
        );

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
                "dev_111122223333",
                5,
                &DeviceInputPayload::Button(DeviceButton::Lock),
            )
            .is_some()
        );
        assert!(
            build_input_request(
                "dev_111122223333",
                5,
                &DeviceInputPayload::Touch {
                    phase: TouchPhase::Begin,
                    x: 0.25,
                    y: 0.75,
                },
            )
            .is_some()
        );
        assert!(
            build_input_request(
                "dev_111122223333",
                5,
                &DeviceInputPayload::Key {
                    phase: KeyPhase::Down,
                    code: "Backspace",
                },
            )
            .is_some()
        );
        assert!(!DeviceAction::Input.is_mutating());
        assert!(
            build_input_request(
                "dev_111122223333",
                5,
                &DeviceInputPayload::Scroll {
                    x: 0.5,
                    y: 0.5,
                    dx: 0.0,
                    dy: -120.0,
                },
            )
            .is_some()
        );
    }

    #[test]
    fn response_and_push_parsers_enforce_session_and_revision() {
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
            parse_devices_response(base, DeviceAction::List, "sess-1", None, Some(4)),
            Err(ResponseError::StaleRevision)
        );

        let with_frame = json!({
            "action": "list",
            "session": "sess-1",
            "revision": 4,
            "environment": { "android": true, "ios": false, "iosStream": false, "problems": [] },
            "devices": [],
            "frame": { "deviceId": "dev_1", "width": 1, "height": 1, "png": TINY_PNG_B64 }
        });
        assert_eq!(
            parse_devices_response(with_frame, DeviceAction::List, "sess-1", None, Some(3)),
            Err(ResponseError::UnexpectedFrame)
        );

        let push_frame = parse_device_push_event(
            json!({
                "event": "frame",
                "session": "sess-1",
                "deviceId": "dev_1",
                "seq": 7,
                "format": "png",
                "width": 1,
                "height": 1,
                "data": TINY_PNG_B64,
            }),
            "sess-1",
        );
        assert!(matches!(push_frame, Some(DevicePushEvent::Frame(f)) if f.seq == Some(7)));
        assert!(
            parse_device_push_event(
                json!({
                    "event": "changed",
                    "session": "sess-other",
                    "revision": 2,
                    "environment": { "android": true, "ios": false, "iosStream": false, "problems": [] },
                    "devices": []
                }),
                "sess-1"
            )
            .is_none()
        );
    }

    #[test]
    fn frame_decoder_enforces_bare_base64_and_size_pixel_bounds() {
        let ok = decode_device_frame(RawDeviceFrame {
            device_id: "dev_1".into(),
            width: 1,
            height: 1,
            data: TINY_PNG_B64.into(),
            format: FrameFormat::Png,
            seq: Some(3),
        })
        .expect("1x1 PNG should decode");
        assert_eq!((ok.width, ok.height, ok.seq), (1, 1, Some(3)));

        let wrong_fmt = decode_device_frame(RawDeviceFrame {
            device_id: "dev_1".into(),
            width: 1,
            height: 1,
            data: TINY_PNG_B64.into(),
            format: FrameFormat::Jpeg,
            seq: None,
        });
        assert_eq!(wrong_fmt, Err(FrameDecodeError::InvalidImage));

        let data_uri = decode_device_frame(RawDeviceFrame {
            device_id: "dev_1".into(),
            width: 1,
            height: 1,
            data: format!("data:image/png;base64,{TINY_PNG_B64}"),
            format: FrameFormat::Png,
            seq: None,
        });
        assert_eq!(data_uri, Err(FrameDecodeError::InvalidBase64));

        let dim_mismatch = decode_device_frame(RawDeviceFrame {
            device_id: "dev_1".into(),
            width: 2,
            height: 1,
            data: TINY_PNG_B64.into(),
            format: FrameFormat::Png,
            seq: None,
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
    fn immediate_move_shutdown_appearance_and_teardown_state_transitions() {
        let mut state = State::default();
        assert_eq!(state.sync_binding(Some(1), Some("sess-a")), (true, None));

        // Move selects the moved device immediately with no confirmation step.
        let move_pending = PendingRequest {
            token: 10,
            row_id: 1,
            session_key: "sess-a".into(),
            action: DeviceAction::Move,
            device_id: Some("dev_1".into()),
            view_generation: state.view_generation,
        };
        let move_resp = DevicesResponse {
            action: DeviceAction::Move,
            session: "sess-a".into(),
            revision: 2,
            environment: DeviceEnvironment {
                android: true,
                ios: false,
                ios_stream: false,
                problems: vec![],
            },
            devices: vec![sample_device(
                "dev_1",
                DeviceHolder::Here,
                DeviceState::Booted,
                DeviceControl::Idle,
                vec![],
            )],
            frame: None,
            target_device_id: Some("dev_1".into()),
            appearance: None,
            stream: None,
            recording: None,
            saved_capture: None,
        };
        assert_eq!(
            state.apply_response(&move_pending, move_resp, true),
            ApplyOutcome::Updated
        );
        assert_eq!(state.selected_device_id.as_deref(), Some("dev_1"));
        assert!(!state.show_list);

        // Appearance rollback on error preserves prior value.
        state.more_open = true;
        state.appearance_device_id = Some("dev_1".into());
        state.appearance = Some(DeviceAppearance::Dark);
        state.appearance_previous = Some(DeviceAppearance::Light);
        let set_app_pending = PendingRequest {
            token: 11,
            row_id: 1,
            session_key: "sess-a".into(),
            action: DeviceAction::SetAppearance,
            device_id: Some("dev_1".into()),
            view_generation: state.view_generation,
        };
        state.apply_error(&set_app_pending, "request_failed".into());
        assert_eq!(state.appearance, Some(DeviceAppearance::Light));

        // Shutdown clears stream and keeps the tab on the shut-down device.
        state.watched_device_id = Some("dev_1".into());
        state.list_watched = true;
        let shut_pending = PendingRequest {
            token: 12,
            row_id: 1,
            session_key: "sess-a".into(),
            action: DeviceAction::Shutdown,
            device_id: Some("dev_1".into()),
            view_generation: state.view_generation,
        };
        let shut_resp = DevicesResponse {
            action: DeviceAction::Shutdown,
            session: "sess-a".into(),
            revision: 3,
            environment: DeviceEnvironment {
                android: true,
                ios: false,
                ios_stream: false,
                problems: vec![],
            },
            devices: vec![sample_device(
                "dev_1",
                DeviceHolder::Here,
                DeviceState::Shutdown,
                DeviceControl::Idle,
                vec![],
            )],
            frame: None,
            target_device_id: Some("dev_1".into()),
            appearance: None,
            stream: None,
            recording: None,
            saved_capture: None,
        };
        assert_eq!(
            state.apply_response(&shut_pending, shut_resp, true),
            ApplyOutcome::Updated
        );
        assert!(state.watched_device_id.is_none());
        assert_eq!(state.selected_device_id.as_deref(), Some("dev_1"));

        // clear_view marks bound row for unwatchList teardown.
        state.clear_view();
        assert!(!state.list_watched);
        assert_eq!(state.pending_teardown_row, Some(1));

        // Switching session clears all state and bumps generations.
        let prev_view_gen = state.view_generation;
        let (changed, teardown) = state.sync_binding(Some(2), Some("sess-b"));
        assert!(changed);
        assert_eq!(teardown, Some(1));
        assert!(state.snapshot.is_none());
        assert_ne!(state.view_generation, prev_view_gen);
    }
}
