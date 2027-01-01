//! Native Remote Desktop direct Data Lane viewer session host (`sh.kettu.remote-desktop`).
//!
//! Bridges one authenticated owner peer's `rd/control` and `rd/video` lanes onto the verified
//! native helper's [`ViewerBus`] / [`ViewerStreams`]:
//! - Strict validation of open metadata, framing, coordinates, input events, and display indices.
//! - Enforces `allow_control` and view/control transitions; never escalates without permission.
//! - No remote agent automation tools and no clipboard sharing (always advertises `clipboard: false`).
//! - Sanitizes all plugin->host events before emitting; never forwards private paths or raw errors.
//! - Promptly releases held keys and mouse buttons on mode drop, display change, pause, stop, or drop.
//! - Strict bounds on decoder buffers, tracked held inputs, outbound control, and outbound video.

mod protocol;
mod video;

#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::helper::{ViewerBus, ViewerEvent, ViewerStreams};
use protocol::{
    CloseReason, Codec, ControlDecoder, DisplayInfo, InputEvent, KeyAction, MAX_SAFE_INTEGER, Mode,
    MouseAction, MouseButton, PluginControl, ViewerControl, build_session_closed, encode_control,
    parse_open_meta, parse_plugin_control, parse_viewer_control, sanitize_device_name,
    sanitize_displays, validate_device_id,
};
use video::VideoPipeline;

const IDLE_SUSPEND_DURATION: Duration = Duration::from_secs(300);
const KEYFRAME_RECOVERY_COOLDOWN: Duration = Duration::from_millis(500);

const MAX_OUTBOUND_CONTROL_MESSAGES: usize = 64;
const MAX_OUTBOUND_CONTROL_BYTES: usize = 262_144;
const MAX_HELPER_POLL_BURST: usize = 32;
const MAX_TRACKED_KEYS: usize = 64;

/// Abstraction over `super::helper::ViewerStreams` so unit tests can drive `ViewerCore`
/// without constructing private fields on `ViewerBus` or `ViewerStreams`.
trait HelperStreams: Send {
    fn control(&mut self, msg: &Value) -> Result<(), &'static str>;
    fn poll(&mut self) -> Result<Option<ViewerEvent>, &'static str>;
}

impl HelperStreams for ViewerStreams {
    fn control(&mut self, msg: &Value) -> Result<(), &'static str> {
        ViewerStreams::control(self, msg)
    }

    fn poll(&mut self) -> Result<Option<ViewerEvent>, &'static str> {
        ViewerStreams::poll(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ControlKind {
    SessionReady,
    DisplaysChanged,
    CursorState,
    SessionStats,
    ModeChanged,
    Notice,
    Pong,
    SessionClosed,
}

impl ControlKind {
    fn is_coalescable(self) -> bool {
        matches!(
            self,
            Self::SessionReady
                | Self::DisplaysChanged
                | Self::CursorState
                | Self::SessionStats
                | Self::ModeChanged
        )
    }

    fn is_evictable(self) -> bool {
        matches!(self, Self::CursorState | Self::SessionStats | Self::Pong)
    }
}

struct OutboundControl {
    kind: ControlKind,
    bytes: Vec<u8>,
}

/// Authenticated owner direct Data Lane Remote Desktop viewer session.
pub(super) struct Viewer(ViewerCore<ViewerStreams>);

pub(super) fn display_list(raw: &[Value]) -> Vec<Value> {
    sanitize_displays(raw)
        .iter()
        .map(DisplayInfo::to_json)
        .collect()
}

impl Viewer {
    pub(super) fn open(
        bus: &ViewerBus,
        device_id: &str,
        device_name: &str,
        meta: &Value,
        allow_control: bool,
        authorize: impl FnOnce(bool) -> Result<(), &'static str>,
    ) -> Result<Self, &'static str> {
        let valid_device_id = validate_device_id(device_id)?;
        let clean_device_name = sanitize_device_name(device_name);
        let open_meta = parse_open_meta(meta)?;
        let raw_displays = bus.displays();
        let streams = bus.open(&open_meta.viewer_id, &valid_device_id, &clean_device_name)?;
        authorize(allow_control && open_meta.requested_mode == Mode::Control)?;
        ViewerCore::open_with_streams(
            streams,
            &raw_displays,
            valid_device_id,
            clean_device_name,
            open_meta,
            allow_control,
        )
        .map(Self)
    }

    pub(super) fn id(&self) -> &str {
        self.0.id()
    }

    pub(super) fn controlling(&self) -> bool {
        self.0.controlling()
    }

    pub(super) fn controller(&self) -> Value {
        self.0.active_controller_json()
    }

    pub(super) fn receive(
        &mut self,
        data: &[u8],
        authorize: impl FnMut(bool) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        self.0.receive_checked(data, authorize)
    }

    pub(super) fn poll(&mut self) -> Result<Option<(bool, Vec<u8>)>, &'static str> {
        self.0.poll_at(Instant::now())
    }
}

struct ViewerCore<S: HelperStreams> {
    streams: S,
    viewer_id: String,
    device_id: String,
    device_name: String,
    allow_control: bool,
    mode: Mode,
    codec: Codec,
    displays: Vec<DisplayInfo>,
    display_index: u8,
    width: u64,
    height: u64,
    hardware_encoder: bool,
    paused: bool,
    paused_at: Option<Instant>,
    video_attached: bool,
    last_recovery_keyframe: Option<Instant>,
    pressed_keys: Vec<String>,
    pressed_buttons: Vec<MouseButton>,
    control_decoder: ControlDecoder,
    outbound_control: VecDeque<OutboundControl>,
    outbound_control_bytes: usize,
    video: VideoPipeline,
    closing_reason: Option<CloseReason>,
    closed: bool,
    released_on_teardown: bool,
}

impl<S: HelperStreams> ViewerCore<S> {
    fn open_with_streams(
        mut streams: S,
        raw_displays: &[Value],
        device_id: String,
        device_name: String,
        open_meta: protocol::OpenMeta,
        allow_control: bool,
    ) -> Result<Self, &'static str> {
        let displays = sanitize_displays(raw_displays);
        let active_display = displays
            .iter()
            .find(|d| d.index == open_meta.display_index)
            .or_else(|| displays.iter().find(|d| d.primary))
            .or_else(|| displays.first())
            .cloned()
            .unwrap_or_else(DisplayInfo::fallback_primary);

        let mode = if allow_control && open_meta.requested_mode == Mode::Control {
            Mode::Control
        } else {
            Mode::View
        };

        let start_msg = json!({
            "type": "session.start",
            "viewerId": open_meta.viewer_id,
            "mode": mode.as_str(),
            "quality": open_meta.quality.as_str(),
            "codec": open_meta.codec.as_str(),
            "displayIndex": active_display.index,
            "mapPrimaryModifier": open_meta.map_primary_modifier,
            "localCursor": open_meta.local_cursor,
            "transportHint": "direct",
        });
        streams.control(&start_msg)?;

        let mut core = Self {
            streams,
            viewer_id: open_meta.viewer_id,
            device_id,
            device_name,
            allow_control,
            mode,
            codec: open_meta.codec,
            displays,
            display_index: active_display.index,
            width: active_display.width,
            height: active_display.height,
            hardware_encoder: false,
            paused: false,
            paused_at: None,
            video_attached: false,
            last_recovery_keyframe: None,
            pressed_keys: Vec::new(),
            pressed_buttons: Vec::new(),
            control_decoder: ControlDecoder::default(),
            outbound_control: VecDeque::new(),
            outbound_control_bytes: 0,
            video: VideoPipeline::default(),
            closing_reason: None,
            closed: false,
            released_on_teardown: false,
        };

        let ready = core.build_session_ready_json();
        core.enqueue_control(ControlKind::SessionReady, &ready)?;
        Ok(core)
    }

    fn id(&self) -> &str {
        &self.viewer_id
    }

    fn controlling(&self) -> bool {
        self.allow_control
            && self.mode == Mode::Control
            && !self.closed
            && self.closing_reason.is_none()
    }

    fn receive_checked(
        &mut self,
        data: &[u8],
        mut authorize: impl FnMut(bool) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        if self.closed || self.closing_reason.is_some() {
            return Err("session_closed");
        }
        for raw in self.control_decoder.push(data)? {
            let Some(command) = parse_viewer_control(&raw) else {
                continue;
            };
            let requesting = self.allow_control
                && matches!(
                    command,
                    ViewerControl::SetMode(Mode::Control) | ViewerControl::TakeOver
                );
            // A batch may contain a takeover immediately followed by input.
            // Obtain the OS control lease before either reaches the helper.
            authorize(requesting || self.controlling())?;
            self.handle_viewer_control(command)?;
            authorize(self.controlling())?;
        }
        Ok(())
    }

    #[cfg(test)]
    fn receive(&mut self, data: &[u8]) -> Result<(), &'static str> {
        self.receive_checked(data, |_| Ok(()))
    }

    fn poll_at(&mut self, now: Instant) -> Result<Option<(bool, Vec<u8>)>, &'static str> {
        if self.closed {
            return Err(self
                .closing_reason
                .map(CloseReason::as_str)
                .unwrap_or("session_closed"));
        }

        if self.closing_reason.is_none()
            && self
                .paused_at
                .is_some_and(|at| now.saturating_duration_since(at) >= IDLE_SUSPEND_DURATION)
        {
            self.begin_close(CloseReason::IdleTimeout);
        }

        if !self.video_attached {
            self.video_attached = true;
            if self.closing_reason.is_none() {
                self.video.on_video_attached(self.paused);
                if !self.paused
                    && self
                        .streams
                        .control(&json!({ "type": "video.requestKeyframe" }))
                        .is_err()
                {
                    self.begin_close(CloseReason::PluginStopped);
                }
            }
        }

        if self.closing_reason.is_none() {
            let mut pumped = 0usize;
            while pumped < MAX_HELPER_POLL_BURST
                && self.outbound_control.len() < MAX_OUTBOUND_CONTROL_MESSAGES
                && !self.video.is_backpressured()
            {
                match self.streams.poll() {
                    Ok(Some(ViewerEvent::Control(val))) => {
                        if self.handle_plugin_control(&val).is_err() {
                            self.begin_close(CloseReason::PluginStopped);
                            break;
                        }
                        pumped += 1;
                    }
                    Ok(Some(ViewerEvent::Video(chunk))) => {
                        match self.video.push_chunk(&chunk, self.paused) {
                            Ok(outcome) => {
                                if outcome.request_keyframe {
                                    self.request_recovery_keyframe(now);
                                }
                            }
                            Err(_) => {
                                self.begin_close(CloseReason::PluginStopped);
                                break;
                            }
                        }
                        pumped += 1;
                    }
                    Ok(None) => break,
                    Err(_) => {
                        self.begin_close(CloseReason::PluginStopped);
                        break;
                    }
                }
            }
        }

        if let Some(ctrl) = self.pop_control() {
            return Ok(Some((true, ctrl)));
        }

        if self.closing_reason.is_none()
            && !self.paused
            && let Some(video_packet) = self.video.pop()
        {
            return Ok(Some((false, video_packet)));
        }

        if let Some(reason) = self.closing_reason {
            self.closed = true;
            return Err(reason.as_str());
        }

        Ok(None)
    }

    fn handle_viewer_control(&mut self, msg: ViewerControl) -> Result<(), &'static str> {
        match msg {
            ViewerControl::Input(event) => {
                if !self.controlling() || self.paused {
                    return Ok(());
                }
                self.track_input(&event);
                let payload = json!({
                    "type": "input",
                    "event": event.to_json(),
                });
                self.send_helper_control(&payload)?;
            }
            ViewerControl::InputReleaseAll => {
                if !self.controlling() {
                    return Ok(());
                }
                self.pressed_keys.clear();
                self.pressed_buttons.clear();
                self.send_helper_control(&json!({ "type": "input.releaseAll" }))?;
            }
            ViewerControl::VideoAck(ack) => {
                self.video.on_ack(ack.seq);
                self.send_helper_control(&ack.to_plugin_json())?;
            }
            ViewerControl::VideoPause { paused } => {
                let was_paused = self.paused;
                if paused && !was_paused {
                    if self.controlling() || self.has_held_inputs() {
                        self.release_inputs_strict()?;
                    }
                    self.paused = true;
                    self.paused_at = Some(Instant::now());
                    self.video.on_pause();
                    self.send_helper_control(&json!({ "type": "video.pause", "paused": true }))?;
                } else if !paused && was_paused {
                    self.paused = false;
                    self.paused_at = None;
                    self.video.on_resume();
                    self.send_helper_control(&json!({ "type": "video.pause", "paused": false }))?;
                    self.send_helper_control(&json!({ "type": "video.requestKeyframe" }))?;
                } else {
                    self.send_helper_control(&json!({ "type": "video.pause", "paused": paused }))?;
                }
            }
            ViewerControl::VideoRequestKeyframe => {
                self.video
                    .on_request_keyframe(self.video_attached, self.paused);
                self.send_helper_control(&json!({ "type": "video.requestKeyframe" }))?;
            }
            ViewerControl::SetQuality(quality) => {
                self.send_helper_control(&json!({
                    "type": "session.setQuality",
                    "quality": quality.as_str(),
                }))?;
            }
            ViewerControl::SelectDisplay { display_index } => {
                if !self.displays.is_empty()
                    && !self.displays.iter().any(|d| d.index == display_index)
                {
                    return Ok(());
                }
                if self.controlling() || self.has_held_inputs() {
                    self.release_inputs_strict()?;
                }
                self.display_index = display_index;
                if let Some(d) = self.displays.iter().find(|d| d.index == display_index) {
                    self.width = d.width;
                    self.height = d.height;
                }
                self.send_helper_control(&json!({
                    "type": "session.selectDisplay",
                    "displayIndex": display_index,
                }))?;
            }
            ViewerControl::SetMode(requested) => {
                self.apply_mode_request(requested)?;
            }
            ViewerControl::TakeOver => {
                self.apply_mode_request(Mode::Control)?;
            }
            ViewerControl::SetLocalCursor { local_cursor } => {
                self.send_helper_control(&json!({
                    "type": "session.setLocalCursor",
                    "localCursor": local_cursor,
                }))?;
            }
            ViewerControl::Ping { id, sent_at_ms } => {
                let pong = json!({
                    "type": "session.pong",
                    "id": id,
                    "sentAtMs": sent_at_ms,
                    "hostTimeMs": host_time_ms(),
                });
                self.enqueue_control(ControlKind::Pong, &pong)?;
            }
        }
        Ok(())
    }

    fn apply_mode_request(&mut self, requested: Mode) -> Result<(), &'static str> {
        let granted = if requested == Mode::Control && self.allow_control {
            Mode::Control
        } else {
            Mode::View
        };

        if granted != self.mode {
            if self.mode == Mode::Control {
                self.release_inputs_strict()?;
            }
            self.mode = granted;
            self.send_helper_control(&json!({
                "type": "session.setMode",
                "mode": granted.as_str(),
            }))?;
        }

        let changed = self.build_mode_changed_json();
        self.enqueue_control(ControlKind::ModeChanged, &changed)?;
        Ok(())
    }

    fn handle_plugin_control(&mut self, raw: &Value) -> Result<(), &'static str> {
        let Some(parsed) = parse_plugin_control(raw) else {
            return Ok(());
        };
        match parsed {
            PluginControl::SessionReady {
                viewer_id,
                displays,
                active_display_index,
                codec,
                hardware,
                width,
                height,
            } => {
                if viewer_id.as_deref().is_some_and(|id| id != self.viewer_id) {
                    return Ok(());
                }
                if !displays.is_empty() {
                    self.displays = displays;
                }
                if let Some(idx) = active_display_index {
                    self.display_index = idx;
                }
                if let Some(c) = codec {
                    self.codec = c;
                }
                if let Some(hw) = hardware {
                    self.hardware_encoder = hw;
                }
                if let Some(w) = width {
                    self.width = w;
                }
                if let Some(h) = height {
                    self.height = h;
                }
                let ready = self.build_session_ready_json();
                self.enqueue_control(ControlKind::SessionReady, &ready)?;
            }
            PluginControl::DisplaysChanged {
                displays,
                active_display_index,
            } => {
                self.display_index = active_display_index;
                if let Some(d) = displays.iter().find(|d| d.index == active_display_index) {
                    self.width = d.width;
                    self.height = d.height;
                }
                self.displays = displays;
                let msg = json!({
                    "type": "displays.changed",
                    "displays": self.displays_json_raw(),
                    "activeDisplayIndex": self.display_index,
                });
                self.enqueue_control(ControlKind::DisplaysChanged, &msg)?;
            }
            PluginControl::CursorState {
                x,
                y,
                visible,
                shape,
            } => {
                let msg = json!({
                    "type": "cursor.state",
                    "x": x,
                    "y": y,
                    "visible": visible,
                    "shape": shape,
                });
                self.enqueue_control(ControlKind::CursorState, &msg)?;
            }
            PluginControl::Notice { code, message } => {
                if code == "permission_lost" && self.mode == Mode::Control {
                    self.release_inputs_best_effort();
                    self.mode = Mode::View;
                    let _ = self.streams.control(&json!({
                        "type": "session.setMode",
                        "mode": "view",
                    }));
                    let changed = self.build_mode_changed_json();
                    self.enqueue_control(ControlKind::ModeChanged, &changed)?;
                }
                let msg = json!({
                    "type": "notice",
                    "code": code,
                    "message": message,
                });
                self.enqueue_control(ControlKind::Notice, &msg)?;
            }
            PluginControl::SessionStats(stats) => {
                self.enqueue_control(ControlKind::SessionStats, &stats)?;
            }
        }
        Ok(())
    }

    fn send_helper_control(&mut self, msg: &Value) -> Result<(), &'static str> {
        if self.streams.control(msg).is_err() {
            self.begin_close(CloseReason::PluginStopped);
            return Err("plugin_stopped");
        }
        Ok(())
    }

    fn request_recovery_keyframe(&mut self, now: Instant) {
        if self.paused || self.closing_reason.is_some() {
            return;
        }
        if self
            .last_recovery_keyframe
            .is_some_and(|at| now.saturating_duration_since(at) < KEYFRAME_RECOVERY_COOLDOWN)
        {
            return;
        }
        self.last_recovery_keyframe = Some(now);
        if self
            .streams
            .control(&json!({ "type": "video.requestKeyframe" }))
            .is_err()
        {
            self.begin_close(CloseReason::PluginStopped);
        }
    }

    fn track_input(&mut self, event: &InputEvent) {
        match event {
            InputEvent::Key {
                code,
                action: KeyAction::Down,
                ..
            } => {
                if !self.pressed_keys.iter().any(|k| k == code) {
                    if self.pressed_keys.len() >= MAX_TRACKED_KEYS {
                        self.pressed_keys.remove(0);
                    }
                    self.pressed_keys.push(code.clone());
                }
            }
            InputEvent::Key {
                code,
                action: KeyAction::Up,
                ..
            } => {
                self.pressed_keys.retain(|k| k != code);
            }
            InputEvent::MouseButton {
                button,
                action: MouseAction::Down,
                ..
            } => {
                if !self.pressed_buttons.contains(button) {
                    self.pressed_buttons.push(*button);
                }
            }
            InputEvent::MouseButton {
                button,
                action: MouseAction::Up,
                ..
            } => {
                self.pressed_buttons.retain(|b| b != button);
            }
            _ => {}
        }
    }

    fn has_held_inputs(&self) -> bool {
        !self.pressed_keys.is_empty() || !self.pressed_buttons.is_empty()
    }

    fn release_inputs_strict(&mut self) -> Result<(), &'static str> {
        let buttons: Vec<MouseButton> = self.pressed_buttons.drain(..).rev().collect();
        let keys: Vec<String> = self.pressed_keys.drain(..).rev().collect();
        for button in buttons {
            self.send_helper_control(&json!({
                "type": "input",
                "event": {
                    "kind": "mouseButton",
                    "button": button.as_str(),
                    "action": "up",
                    "modifiers": [],
                },
            }))?;
        }
        for code in keys {
            self.send_helper_control(&json!({
                "type": "input",
                "event": {
                    "kind": "key",
                    "code": code,
                    "action": "up",
                    "modifiers": [],
                },
            }))?;
        }
        self.send_helper_control(&json!({ "type": "input.releaseAll" }))
    }

    fn release_inputs_best_effort(&mut self) {
        let buttons: Vec<MouseButton> = self.pressed_buttons.drain(..).rev().collect();
        let keys: Vec<String> = self.pressed_keys.drain(..).rev().collect();
        for button in buttons {
            let _ = self.streams.control(&json!({
                "type": "input",
                "event": {
                    "kind": "mouseButton",
                    "button": button.as_str(),
                    "action": "up",
                    "modifiers": [],
                },
            }));
        }
        for code in keys {
            let _ = self.streams.control(&json!({
                "type": "input",
                "event": {
                    "kind": "key",
                    "code": code,
                    "action": "up",
                    "modifiers": [],
                },
            }));
        }
        let _ = self.streams.control(&json!({ "type": "input.releaseAll" }));
    }

    fn begin_close(&mut self, reason: CloseReason) {
        if self.closing_reason.is_some() {
            return;
        }
        self.closing_reason = Some(reason);
        if self.mode == Mode::Control || self.has_held_inputs() {
            self.release_inputs_best_effort();
            self.released_on_teardown = true;
        }
        self.mode = Mode::View;
        self.video.on_pause();
        let closed_msg = build_session_closed(&self.viewer_id, reason);
        let _ = self.enqueue_control(ControlKind::SessionClosed, &closed_msg);
    }

    fn active_controller_json(&self) -> Value {
        if self.controlling() {
            json!({
                "viewerId": self.viewer_id,
                "deviceId": self.device_id,
                "deviceName": self.device_name,
                "via": "direct",
            })
        } else {
            Value::Null
        }
    }

    fn displays_json_raw(&self) -> Value {
        Value::Array(self.displays.iter().map(DisplayInfo::to_json).collect())
    }

    fn displays_json_for_ready(&self) -> Value {
        if !self.displays.is_empty() {
            return self.displays_json_raw();
        }
        let fallback = DisplayInfo {
            id: u64::from(self.display_index),
            index: self.display_index,
            name: format!("Display {}", self.display_index + 1),
            width: self.width,
            height: self.height,
            scale_factor: 1.0,
            primary: self.display_index == 0,
        };
        Value::Array(vec![fallback.to_json()])
    }

    fn build_session_ready_json(&self) -> Value {
        json!({
            "type": "session.ready",
            "viewerId": self.viewer_id,
            "mode": self.mode.as_str(),
            "displays": self.displays_json_for_ready(),
            "activeDisplayIndex": self.display_index,
            "codec": self.codec.as_str(),
            "hardware": self.hardware_encoder,
            "width": self.width,
            "height": self.height,
            "activeController": self.active_controller_json(),
            "agentOperator": Value::Null,
            "clipboard": false,
        })
    }

    fn build_mode_changed_json(&self) -> Value {
        json!({
            "type": "mode.changed",
            "viewerId": self.viewer_id,
            "mode": self.mode.as_str(),
            "activeController": self.active_controller_json(),
        })
    }

    fn enqueue_control(&mut self, kind: ControlKind, msg: &Value) -> Result<(), &'static str> {
        let bytes = encode_control(msg)?;
        let new_len = bytes.len();

        if kind.is_coalescable()
            && let Some(slot) = self.outbound_control.iter_mut().find(|c| c.kind == kind)
        {
            let projected = self
                .outbound_control_bytes
                .saturating_sub(slot.bytes.len())
                .saturating_add(new_len);
            if projected <= MAX_OUTBOUND_CONTROL_BYTES {
                self.outbound_control_bytes = projected;
                slot.bytes = bytes;
                return Ok(());
            }
        }

        while self.outbound_control.len() >= MAX_OUTBOUND_CONTROL_MESSAGES
            || self.outbound_control_bytes.saturating_add(new_len) > MAX_OUTBOUND_CONTROL_BYTES
        {
            if !self.evict_one_control(kind == ControlKind::SessionClosed) {
                if kind == ControlKind::Pong {
                    // Drop excess ping responses under flood rather than tearing down the session.
                    return Ok(());
                }
                return Err("unavailable");
            }
        }

        self.outbound_control_bytes = self.outbound_control_bytes.saturating_add(new_len);
        self.outbound_control
            .push_back(OutboundControl { kind, bytes });
        Ok(())
    }

    fn evict_one_control(&mut self, allow_any: bool) -> bool {
        if let Some(pos) = self
            .outbound_control
            .iter()
            .position(|c| c.kind.is_evictable())
        {
            if let Some(removed) = self.outbound_control.remove(pos) {
                self.outbound_control_bytes = self
                    .outbound_control_bytes
                    .saturating_sub(removed.bytes.len());
                return true;
            }
        }
        if allow_any
            && let Some(pos) = self
                .outbound_control
                .iter()
                .position(|c| c.kind != ControlKind::SessionClosed)
            && let Some(removed) = self.outbound_control.remove(pos)
        {
            self.outbound_control_bytes = self
                .outbound_control_bytes
                .saturating_sub(removed.bytes.len());
            return true;
        }
        false
    }

    fn pop_control(&mut self) -> Option<Vec<u8>> {
        let item = self.outbound_control.pop_front()?;
        self.outbound_control_bytes = self.outbound_control_bytes.saturating_sub(item.bytes.len());
        Some(item.bytes)
    }
}

impl<S: HelperStreams> Drop for ViewerCore<S> {
    fn drop(&mut self) {
        if !self.released_on_teardown && (self.mode == Mode::Control || self.has_held_inputs()) {
            self.release_inputs_best_effort();
            self.released_on_teardown = true;
        }
        self.mode = Mode::View;
        self.closed = true;
    }
}

fn host_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| {
            u64::try_from(d.as_millis())
                .unwrap_or(MAX_SAFE_INTEGER)
                .min(MAX_SAFE_INTEGER)
        })
        .unwrap_or(0)
}
