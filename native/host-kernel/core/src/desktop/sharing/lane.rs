//! An authenticated direct peer can open one matched control/video pair. A
//! generation is never reused across stop, disconnect, or listener replacement.
use super::SharingMode;
use super::helper::{DataLaneAttachment, ViewerBus, ViewerSummary};
use super::viewer::Viewer;
use crate::transport::channel::{BYTES_PER_FRAME, ChannelMessage};
use crate::transport::session::{
    DataLaneControlMessage as Control, LaneTarget, MAX_STREAM_WINDOW_BYTES, parse_data_lane_message,
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const INPUT_WINDOW: u32 = 262_144;
const VIDEO_WINDOW: u32 = 1_048_576;
const ATTACH_TIMEOUT: Duration = Duration::from_secs(15);
type ResultOf<T> = Result<T, &'static str>;
pub(crate) type ControlLock = Arc<dyn Fn() -> ResultOf<Box<dyn Send>> + Send + Sync>;

#[derive(Default)]
struct State {
    bus: Option<ViewerBus>,
    generation: u64,
    owner: Option<u64>,
    summary: ViewerSummary,
    controller: Value,
    helper: super::helper::HelperState,
    installed: bool,
    permissions_ready: bool,
    before_control: Option<ControlLock>,
    auto_lock: bool,
    stopped: bool,
}

impl State {
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.owner = None;
        self.summary = ViewerSummary::default();
        self.controller = Value::Null;
    }
}

#[derive(Clone, Default)]
pub(crate) struct LaneHub(Arc<Mutex<State>>);

impl LaneHub {
    pub(crate) fn policy(&self, auto_lock: bool, pause: ControlLock) {
        if let Ok(mut state) = self.0.lock() {
            state.auto_lock = auto_lock;
            state.before_control = Some(pause);
        }
    }

    pub(crate) fn stop(&self) {
        if let Ok(mut state) = self.0.lock() {
            state.stopped = true;
            state.bus = None;
            state.invalidate();
        }
    }

    pub(super) fn same_host(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(super) fn attachment(&self, bus: ViewerBus) -> Box<dyn DataLaneAttachment> {
        Box::new(Attachment {
            host: self.clone(),
            bus,
        })
    }

    pub(super) fn publish_status(
        &self,
        helper: super::helper::HelperState,
        installed: bool,
        permissions_ready: bool,
    ) {
        if let Ok(mut state) = self.0.lock() {
            state.installed = installed;
            state.permissions_ready = permissions_ready;
            state.helper = helper;
        }
    }

    pub(crate) fn status(&self) -> ResultOf<Value> {
        let state = self.0.lock().map_err(|_| "unavailable")?;
        let enabled = !state.stopped && state.bus.is_some() && state.permissions_ready;
        let displays = state
            .bus
            .as_ref()
            .filter(|_| enabled)
            .map(|bus| super::viewer::display_list(&bus.displays()))
            .unwrap_or_default();
        let perms = state.helper.permissions;
        Ok(json!({
            "supported":state.installed,
            "installed":state.installed,
            "enabled":enabled,
            "permissions":{
                "screenRecording":perms.screen_recording,
                "accessibility":perms.accessibility
            },
            "permissionsReady":state.permissions_ready,
            "hardwareEncoder":state.helper.hardware_encoder,
            "displays":displays,
            "activeController":state.controller,
            "viewerCount":state.summary.viewer_count,
            "agentOperator":null,
        }))
    }
}

struct Attachment {
    host: LaneHub,
    bus: ViewerBus,
}

impl DataLaneAttachment for Attachment {
    fn register(&mut self) -> ResultOf<()> {
        let mut state = self.host.0.lock().map_err(|_| "request_failed")?;
        if state.stopped || state.bus.is_some() {
            return Err("conflict");
        }
        state.invalidate();
        state.bus = Some(self.bus.clone());
        Ok(())
    }

    fn revoke(&mut self) {
        if let Ok(mut state) = self.host.0.lock() {
            state.invalidate();
            state.bus = None;
        }
    }

    fn disconnect_all_viewers(&mut self) -> ResultOf<()> {
        self.host
            .0
            .lock()
            .map_err(|_| "request_failed")?
            .invalidate();
        Ok(())
    }

    fn viewers(&self) -> ViewerSummary {
        self.host
            .0
            .lock()
            .map(|s| s.summary.clone())
            .unwrap_or_default()
    }
}

struct Lease {
    host: LaneHub,
    generation: u64,
    controller: bool,
    guard: Option<Box<dyn Send>>,
    connected: bool,
}

impl Lease {
    fn reserve(host: &LaneHub) -> ResultOf<(Self, ViewerBus, bool)> {
        let mut state = host.0.lock().map_err(|_| "unavailable")?;
        let bus = state
            .bus
            .clone()
            .filter(|_| !state.stopped)
            .ok_or("restricted")?;
        if state.owner.is_some() {
            return Err("busy");
        }
        state.invalidate();
        let generation = state.generation;
        state.owner = Some(generation);
        let allow_control = state.before_control.is_some();
        Ok((
            Self {
                host: host.clone(),
                generation,
                controller: false,
                guard: None,
                connected: false,
            },
            bus,
            allow_control,
        ))
    }

    fn validate(&self) -> ResultOf<()> {
        let state = self.host.0.lock().map_err(|_| "unavailable")?;
        if state.owner == Some(self.generation) && state.bus.is_some() && !state.stopped {
            Ok(())
        } else {
            Err("restricted")
        }
    }

    fn update(&mut self, name: &str, controlling: bool) -> ResultOf<()> {
        let pause = {
            let mut state = self.host.0.lock().map_err(|_| "unavailable")?;
            if state.owner != Some(self.generation) {
                return Err("restricted");
            }
            state.summary = ViewerSummary {
                viewer_count: 1,
                controller: controlling.then(|| name.to_owned()),
                mode: Some(if controlling {
                    SharingMode::Control
                } else {
                    SharingMode::View
                }),
            };
            self.controller = controlling;
            controlling.then(|| state.before_control.clone()).flatten()
        };
        if controlling && self.guard.is_none() {
            let acquire = pause.ok_or("restricted")?;
            self.guard = Some(acquire()?);
            self.validate()?;
        } else if !controlling {
            self.guard.take();
        }
        Ok(())
    }

    fn controller(&self, viewer: &Viewer) -> ResultOf<()> {
        let mut state = self.host.0.lock().map_err(|_| "unavailable")?;
        if state.owner != Some(self.generation) {
            return Err("restricted");
        }
        state.controller = viewer.controller();
        Ok(())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let lock = if let Ok(mut state) = self.host.0.lock() {
            if state.owner == Some(self.generation) {
                state.invalidate();
            }
            self.connected && self.controller && state.auto_lock && state.owner.is_none()
        } else {
            false
        };
        if lock {
            lock_screen();
        }
    }
}

#[cfg(windows)]
fn lock_screen() {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn LockWorkStation() -> i32;
    }
    // SAFETY: the Windows API takes no arguments and retains no pointers.
    if unsafe { LockWorkStation() } == 0 {
        eprintln!("Could not lock the desktop after remote control ended.");
    }
}

#[cfg(not(windows))]
fn lock_screen() {
    eprintln!("Automatic screen locking is unavailable on this platform.");
}

struct Window {
    stream: u32,
    credit: u32,
}

impl Window {
    fn add(&mut self, bytes: u32) -> ResultOf<()> {
        self.credit = self
            .credit
            .checked_add(bytes)
            .filter(|&n| n <= MAX_STREAM_WINDOW_BYTES)
            .ok_or("invalid_request")?;
        Ok(())
    }
}

struct Session {
    viewer: Viewer,
    lease: Lease,
    control: Window,
    video: Option<Window>,
    opened: Instant,
    pending: Option<(bool, Vec<u8>, usize)>,
}

pub(crate) struct InboundLane {
    hub: LaneHub,
    device: String,
    name: String,
    active: Arc<AtomicBool>,
    session: Option<Session>,
}

impl InboundLane {
    pub(crate) fn new(hub: LaneHub, id: String, name: String, active: Arc<AtomicBool>) -> Self {
        Self {
            hub,
            device: id,
            name,
            active,
            session: None,
        }
    }

    pub(crate) fn attached(&self) -> bool {
        self.session.is_some()
    }

    pub(crate) fn current(&self) -> bool {
        self.active.load(Ordering::Acquire)
            && self
                .session
                .as_ref()
                .is_none_or(|s| s.lease.validate().is_ok())
    }

    fn open(&mut self, stream: u32, target: LaneTarget, credit: u32, meta: Value) -> ResultOf<u32> {
        let LaneTarget::Plugin { plugin_id, channel } = target else {
            return Err("unsupported");
        };
        if plugin_id != "sh.kettu.remote-desktop" {
            return Err("unsupported");
        }
        match channel.as_str() {
            "rd/control" if self.session.is_none() => {
                let (mut lease, bus, allow_control) = Lease::reserve(&self.hub)?;
                let viewer = Viewer::open(
                    &bus,
                    &self.device,
                    &self.name,
                    &meta,
                    allow_control,
                    |mode| {
                        if !self.active.load(Ordering::Acquire) {
                            return Err("restricted");
                        }
                        lease.update(&self.name, mode)
                    },
                )?;
                lease.controller(&viewer)?;
                self.session = Some(Session {
                    viewer,
                    lease,
                    control: Window { stream, credit },
                    video: None,
                    opened: Instant::now(),
                    pending: None,
                });
                Ok(INPUT_WINDOW)
            }
            "rd/video" => {
                let session = self.session.as_mut().ok_or("not_found")?;
                session.lease.validate()?;
                if session.video.is_some()
                    || meta["viewerId"] != session.viewer.id()
                    || meta.as_object().is_none_or(|o| o.len() != 1)
                {
                    return Err("conflict");
                }
                session.video = Some(Window { stream, credit });
                session.lease.connected = true;
                Ok(VIDEO_WINDOW)
            }
            "rd/control" => Err("busy"),
            _ => Err("unsupported"),
        }
    }

    pub(crate) fn receive(&mut self, msg: ChannelMessage) -> ResultOf<Option<ChannelMessage>> {
        if !self.current() {
            return Err("restricted");
        }
        let control = match msg {
            ChannelMessage::Json(v) => parse_data_lane_message(&v).ok_or("invalid_request")?,
            ChannelMessage::Bytes { stream, data } => {
                let session = self.session.as_mut().ok_or("invalid_request")?;
                if session.control.stream != stream
                    || data.is_empty()
                    || data.len() > BYTES_PER_FRAME
                {
                    return Err("invalid_request");
                }
                session.lease.validate()?;
                session.viewer.receive(&data, |control| {
                    if !self.active.load(Ordering::Acquire) {
                        return Err("restricted");
                    }
                    session.lease.update(&self.name, control)
                })?;
                session.lease.controller(&session.viewer)?;
                return Ok(Some(ChannelMessage::Json(json!({
                    "type":"lane.credit", "stream":stream, "addBytes":data.len()
                }))));
            }
        };
        match control {
            Control::Open {
                stream,
                target,
                init_window,
                meta,
            } => {
                if stream % 2 == 0 || self.window(stream).is_some() {
                    return Err("invalid_request");
                }
                let ack = match self.open(stream, target, init_window, json!(meta)) {
                    Ok(window) => {
                        json!({"type":"lane.ack","stream":stream,"ok":true,"initWindow":window})
                    }
                    Err(err) => {
                        let code = match err {
                            "restricted" | "forbidden" | "unsupported" | "conflict"
                            | "not_found" | "busy" | "invalid_params" => err,
                            "operation_restricted" => "restricted",
                            "invalid_request" => "invalid_params",
                            _ => "unavailable",
                        };
                        json!({"type":"lane.ack","stream":stream,"ok":false,
                            "error":{"code":code,"message":"Desktop stream unavailable"}})
                    }
                };
                Ok(Some(ChannelMessage::Json(ack)))
            }
            Control::Credit { stream, add_bytes } => {
                self.window(stream)
                    .ok_or("invalid_request")?
                    .add(add_bytes)?;
                Ok(None)
            }
            Control::StreamEnd { .. } | Control::StreamCancel { .. } => Err("session_closed"),
            Control::Ack { .. } => Err("invalid_request"),
        }
    }

    fn window(&mut self, stream: u32) -> Option<&mut Window> {
        let session = self.session.as_mut()?;
        if session.control.stream == stream {
            Some(&mut session.control)
        } else {
            session.video.as_mut().filter(|v| v.stream == stream)
        }
    }

    pub(crate) fn poll(&mut self) -> ResultOf<Option<ChannelMessage>> {
        let Some(session) = self.session.as_mut() else {
            return Ok(None);
        };
        session.lease.validate()?;
        let Some(video) = session.video.as_mut() else {
            return if session.opened.elapsed() < ATTACH_TIMEOUT {
                Ok(None)
            } else {
                Err("timeout")
            };
        };
        if session.pending.is_none() {
            let next = session.viewer.poll()?;
            if session.viewer.controlling() != session.lease.controller {
                session
                    .lease
                    .update(&self.name, session.viewer.controlling())?;
                session.lease.controller(&session.viewer)?;
            }
            let Some((control, bytes)) = next else {
                return Ok(None);
            };
            if bytes.len() > 16 * 1024 * 1024 + 24 || bytes.is_empty() {
                return Err("invalid_request");
            }
            session.pending = Some((control, bytes, 0));
        }
        let (control, bytes, pos) = session.pending.as_mut().ok_or("request_failed")?;
        let window = if *control {
            &mut session.control
        } else {
            video
        };
        let size = (bytes.len() - *pos)
            .min(BYTES_PER_FRAME)
            .min(window.credit as usize);
        if size == 0 {
            return Ok(None);
        }
        window.credit -= size as u32;
        let data = bytes[*pos..*pos + size].to_vec();
        *pos += size;
        if *pos == bytes.len() {
            session.pending.take();
        }
        Ok(Some(ChannelMessage::Bytes {
            stream: window.stream,
            data,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(stream: u32, channel: &str) -> ChannelMessage {
        ChannelMessage::Json(
            json!({"type":"lane.open", "stream":stream, "initWindow":262144,
            "target":{"kind":"plugin","pluginId":"sh.kettu.remote-desktop","channel":channel},
            "meta":{"viewerId":"rd_0123456789abcdef"}}),
        )
    }

    #[test]
    fn paired_peer_still_requires_sharing_and_matching_streams() {
        let active = Arc::new(AtomicBool::new(true));
        let mut lane = InboundLane::new(
            LaneHub::default(),
            "device".into(),
            "Phone".into(),
            active.clone(),
        );
        for (channel, code) in [
            ("rd/control", "restricted"),
            ("rd/video", "not_found"),
            ("other", "unsupported"),
        ] {
            let Some(ChannelMessage::Json(ack)) = lane.receive(open(1, channel)).unwrap() else {
                panic!("missing refusal");
            };
            assert_eq!(ack["ok"], false);
            assert_eq!(ack["error"]["code"], code);
        }
        assert_eq!(lane.receive(open(2, "rd/control")), Err("invalid_request"));
        assert!(
            lane.receive(ChannelMessage::Bytes {
                stream: 1,
                data: vec![1]
            })
            .is_err()
        );
        active.store(false, Ordering::Release);
        assert_eq!(lane.receive(open(3, "rd/control")), Err("restricted"));
    }

    #[test]
    fn invalidation_cannot_release_a_later_lease() {
        let host = LaneHub::default();
        let old = Lease {
            host: host.clone(),
            generation: 1,
            controller: false,
            guard: None,
            connected: false,
        };
        host.0.lock().unwrap().owner = Some(2);
        drop(old);
        assert_eq!(host.0.lock().unwrap().owner, Some(2));
        let mut window = Window {
            stream: 1,
            credit: MAX_STREAM_WINDOW_BYTES,
        };
        assert!(window.add(1).is_err());
    }
}
