//! Core device manager, lease persistence, ownership & control state machine,
//! per-row opaque handle tables, background list polling with backoff,
//! live stream fanout, backpressured preview PNG pump, MP4 recording, and cleanup.

use super::discovery::{
    CachedAndroidProps, FoundDevice, Tools, boot_emulator, boot_simulator, capture_screenshot,
    environment_for_tools, find_tools, kill_emulator, list_android, list_physical_ios,
    list_simulators, query_appearance, set_appearance, shutdown_simulator, wait_simulator_booted,
};
use super::mp4::{
    MAX_RECORDING_BYTES, MAX_RECORDING_SAMPLES, RecordedVideoSample, infer_avc_codec,
    mux_iso_bmff_mp4,
};
use super::protocol::{
    DeviceAppearance, DeviceControlKind, DeviceHolder, DeviceKind, DeviceOrientation,
    DevicePlatform, DeviceScreen, DeviceState, DeviceStreamState, MAX_AGENT_NAME_CHARS,
    MAX_DEVICES, MAX_HOLDER_TITLE_CHARS, MAX_OS_VERSION_CHARS, ParsedRequest, SESSION_DEVICE_LIMIT,
    TouchPhase, WireDeviceEnvironment, WireDeviceInput, WireDeviceItem, default_downloads_dir,
    generate_opaque_handle, is_running_device, is_valid_opaque_handle, is_valid_raw_device_id,
    safe_device_name, sanitize_problems, sanitize_single_line, validate_image_bytes,
    write_unique_capture,
};
use super::stream::{EventSink, LiveDriver, StreamEvent, StreamFrameKind};
use super::*;
use kettu_host_core::desktop::runtime::builtin::CancelToken;
use std::collections::{HashMap, HashSet};
use std::sync::{
    Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};

const DEFAULT_FRAME_INTERVAL_MS: u64 = 250;
const PREVIEW_ACK_STALE_MS: i64 = 1_500;
const LIST_POLL_INTERVAL_MS: u64 = 5_000;
const PROVIDER_BACKOFF_INITIAL_MS: i64 = 10_000;
const PROVIDER_BACKOFF_MAX_MS: i64 = 5 * 60_000;
const UNLISTED_GRACE_MS: i64 = 4_000;
const CONTROL_WAIT_MS: u64 = 20_000;

pub(super) trait DeviceBackend: Send + Sync {
    fn environment(&self) -> WireDeviceEnvironment;
    fn list_devices(&self, from_poll: bool, now: i64) -> ResultOf<Vec<FoundDevice>>;
    fn boot_device(&self, found: &FoundDevice) -> ResultOf<(String, bool)>;
    fn shutdown_device(&self, found: &FoundDevice) -> ResultOf<()>;
    fn screenshot(&self, found: &FoundDevice) -> ResultOf<Vec<u8>>;
    fn appearance(&self, found: &FoundDevice) -> ResultOf<Option<DeviceAppearance>>;
    fn set_appearance(&self, found: &FoundDevice, appearance: DeviceAppearance) -> ResultOf<()>;
    fn start_stream(
        &self,
        found: &FoundDevice,
        sink: EventSink,
    ) -> ResultOf<(LiveDriver, Option<DeviceScreen>, bool)>;
    fn send_direct_input(&self, found: &FoundDevice, input: &WireDeviceInput) -> ResultOf<()>;
}

#[derive(Default)]
struct ProviderBackoff {
    failures: u32,
    next_attempt_at: i64,
}

impl ProviderBackoff {
    fn should_skip(&self, from_poll: bool, now: i64) -> bool {
        from_poll && self.failures > 0 && now < self.next_attempt_at
    }

    fn record_ok(&mut self) {
        self.failures = 0;
        self.next_attempt_at = 0;
    }

    fn record_err(&mut self, now: i64) {
        self.failures = self.failures.saturating_add(1);
        let shift = (self.failures - 1).min(10);
        let delay = (PROVIDER_BACKOFF_INITIAL_MS.saturating_mul(1i64 << shift))
            .min(PROVIDER_BACKOFF_MAX_MS);
        self.next_attempt_at = now.saturating_add(delay);
    }
}

#[derive(Default)]
struct RealBackendState {
    tools: Option<Tools>,
    android_props: HashMap<String, CachedAndroidProps>,
    last_android: Vec<FoundDevice>,
    last_simulators: Vec<FoundDevice>,
    last_physical_ios: Vec<FoundDevice>,
    android_backoff: ProviderBackoff,
    simulators_backoff: ProviderBackoff,
    physical_ios_backoff: ProviderBackoff,
    rotation_steps: HashMap<String, u8>,
}

pub(super) struct RealBackend {
    state: Mutex<RealBackendState>,
}

impl RealBackend {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(RealBackendState::default()),
        }
    }

    fn tools(&self) -> Tools {
        if let Ok(guard) = self.state.lock()
            && let Some(tools) = &guard.tools
        {
            return tools.clone();
        }
        let detected = find_tools();
        if let Ok(mut guard) = self.state.lock() {
            guard.tools = Some(detected.clone());
        }
        detected
    }

    fn invalidate_tools(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.tools = None;
        }
    }
}

impl DeviceBackend for RealBackend {
    fn environment(&self) -> WireDeviceEnvironment {
        let tools = self.tools();
        environment_for_tools(&tools)
    }

    fn list_devices(&self, from_poll: bool, now: i64) -> ResultOf<Vec<FoundDevice>> {
        let tools = self.tools();
        let (skip_sim, skip_phys, skip_android, mut props_cache) = {
            let guard = self.state.lock().map_err(|_| "request_failed")?;
            (
                guard.simulators_backoff.should_skip(from_poll, now),
                guard.physical_ios_backoff.should_skip(from_poll, now),
                guard.android_backoff.should_skip(from_poll, now),
                guard.android_props.clone(),
            )
        };

        let sim_res = match &tools.xcrun {
            Some(xcrun) if !skip_sim => Some(list_simulators(xcrun)),
            None => Some(Ok(Vec::new())),
            _ => None,
        };
        let phys_res = match &tools.xcrun {
            Some(xcrun) if !skip_phys => Some(list_physical_ios(xcrun)),
            None => Some(Ok(Vec::new())),
            _ => None,
        };
        let android_res = if tools.adb.is_some() || tools.emulator.is_some() {
            if skip_android {
                None
            } else {
                Some(list_android(&tools, &mut props_cache))
            }
        } else {
            props_cache.clear();
            Some(Ok(Vec::new()))
        };

        let mut guard = self.state.lock().map_err(|_| "request_failed")?;
        guard.android_props = props_cache;

        if let Some(res) = sim_res {
            match res {
                Ok(list) => {
                    guard.simulators_backoff.record_ok();
                    guard.last_simulators = list;
                }
                Err(_) => guard.simulators_backoff.record_err(now),
            }
        }
        if let Some(res) = phys_res {
            match res {
                Ok(list) => {
                    guard.physical_ios_backoff.record_ok();
                    guard.last_physical_ios = list;
                }
                Err(_) => guard.physical_ios_backoff.record_err(now),
            }
        }
        if let Some(res) = android_res {
            match res {
                Ok(list) => {
                    guard.android_backoff.record_ok();
                    guard.last_android = list;
                }
                Err(_) => guard.android_backoff.record_err(now),
            }
        }

        let mut out = Vec::with_capacity(
            guard.last_simulators.len() + guard.last_physical_ios.len() + guard.last_android.len(),
        );
        out.extend(guard.last_simulators.iter().cloned());
        out.extend(guard.last_physical_ios.iter().cloned());
        out.extend(guard.last_android.iter().cloned());
        Ok(out)
    }

    fn boot_device(&self, found: &FoundDevice) -> ResultOf<(String, bool)> {
        let tools = self.tools();
        match (found.platform, found.kind) {
            (DevicePlatform::Ios, DeviceKind::Simulator) if found.state != DeviceState::Booted => {
                let xcrun = tools.xcrun.as_deref().ok_or("agent_unavailable")?;
                let ours = boot_simulator(xcrun, &found.target)?;
                if let Err(err) = wait_simulator_booted(xcrun, &found.target) {
                    if ours {
                        if let Err(code) = shutdown_simulator(xcrun, &found.target) {
                            eprintln!("Failed to stop simulator after boot failure ({code})");
                        }
                    }
                    return Err(err);
                }
                Ok((found.id.clone(), ours))
            }
            (DevicePlatform::Android, DeviceKind::Emulator)
                if found.state == DeviceState::Shutdown =>
            {
                let (Some(emulator), Some(adb)) = (tools.emulator.as_deref(), tools.adb.as_deref())
                else {
                    self.invalidate_tools();
                    return Err("agent_unavailable");
                };
                let serial = boot_emulator(emulator, adb, &found.target)?;
                Ok((format!("android:{serial}"), true))
            }
            _ => Ok((found.id.clone(), false)),
        }
    }

    fn shutdown_device(&self, found: &FoundDevice) -> ResultOf<()> {
        let tools = self.tools();
        match (found.platform, found.kind) {
            (DevicePlatform::Ios, DeviceKind::Simulator) => shutdown_simulator(
                tools.xcrun.as_deref().ok_or("agent_unavailable")?,
                &found.target,
            ),
            (DevicePlatform::Android, DeviceKind::Emulator) => kill_emulator(
                tools.adb.as_deref().ok_or("agent_unavailable")?,
                &found.target,
            ),
            _ => Err("unsupported_op"),
        }
    }

    fn screenshot(&self, found: &FoundDevice) -> ResultOf<Vec<u8>> {
        let tools = self.tools();
        capture_screenshot(&tools, found)
    }

    fn appearance(&self, found: &FoundDevice) -> ResultOf<Option<DeviceAppearance>> {
        let tools = self.tools();
        query_appearance(&tools, found)
    }

    fn set_appearance(&self, found: &FoundDevice, appearance: DeviceAppearance) -> ResultOf<()> {
        let tools = self.tools();
        set_appearance(&tools, found, appearance)
    }

    fn start_stream(
        &self,
        found: &FoundDevice,
        sink: EventSink,
    ) -> ResultOf<(LiveDriver, Option<DeviceScreen>, bool)> {
        let tools = self.tools();
        LiveDriver::start(&tools, found, sink)
    }

    fn send_direct_input(&self, found: &FoundDevice, input: &WireDeviceInput) -> ResultOf<()> {
        if found.platform != DevicePlatform::Android {
            return Err("agent_unavailable");
        }
        let tools = self.tools();
        let adb = tools.adb.as_deref().ok_or("agent_unavailable")?;
        let dims = super::discovery::query_android_screen(adb, &found.target)
            .map(|s| (s.width, s.height))
            .unwrap_or((1080, 1920));
        let mut step = self
            .state
            .lock()
            .ok()
            .and_then(|g| g.rotation_steps.get(&found.target).copied())
            .unwrap_or(0);
        super::discovery::adb_direct_input(adb, &found.target, dims, input, &mut step)?;
        if let Ok(mut guard) = self.state.lock() {
            guard.rotation_steps.insert(found.target.clone(), step);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SessionMeta {
    pub(super) title: Option<String>,
    pub(super) status: String,
    pub(super) archived: bool,
}

#[derive(Clone, Debug)]
pub(super) enum ControlEntry {
    Agent {
        session_id: String,
        agent_name: Option<String>,
    },
    You {
        session_id: String,
        agent_name: Option<String>,
    },
}

impl ControlEntry {
    fn kind(&self) -> DeviceControlKind {
        match self {
            Self::Agent { .. } => DeviceControlKind::Agent,
            Self::You { .. } => DeviceControlKind::You,
        }
    }

    fn session_id(&self) -> &str {
        match self {
            Self::Agent { session_id, .. } | Self::You { session_id, .. } => session_id,
        }
    }

    fn agent_name(&self) -> Option<&str> {
        match self {
            Self::Agent { agent_name, .. } | Self::You { agent_name, .. } => agent_name.as_deref(),
        }
    }
}

#[derive(Clone, Debug)]
struct DeviceSnapshot {
    raw_id: String,
    name: String,
    kind: DeviceKind,
    holder: DeviceHolder,
    state: DeviceState,
    input: bool,
    control: DeviceControlKind,
    problems: Vec<String>,
}

struct ActiveRecording {
    since: i64,
    device_name: String,
    codec: String,
    description: Vec<u8>,
    width: u32,
    height: u32,
    samples: Vec<RecordedVideoSample>,
    total_bytes: usize,
    awaiting_key: bool,
}

struct PumpSignal {
    wake_flag: Mutex<bool>,
    condvar: Condvar,
}

impl PumpSignal {
    fn new() -> Self {
        Self {
            wake_flag: Mutex::new(false),
            condvar: Condvar::new(),
        }
    }

    fn notify(&self) {
        if let Ok(mut flag) = self.wake_flag.lock() {
            *flag = true;
            self.condvar.notify_all();
        }
    }

    fn wait_timeout(&self, duration: Duration) {
        if let Ok(mut flag) = self.wake_flag.lock() {
            if !*flag {
                let (next, _) = self
                    .condvar
                    .wait_timeout(flag, duration)
                    .unwrap_or_else(|e| e.into_inner());
                flag = next;
            }
            *flag = false;
        }
    }
}

struct ActiveWatch {
    handle: String,
    raw_id: String,
    session_id: String,
    state: DeviceStreamState,
    error: Option<String>,
    screen: Option<DeviceScreen>,
    description: Option<(String, Vec<u8>)>,
    last_keyframe: Option<(Vec<u8>, i64)>,
    has_video_frames: bool,
    preview_seq: u64,
    preview_acked_seq: u64,
    preview_last_sent_at: i64,
    recording: Option<ActiveRecording>,
    pump_stop: Arc<AtomicBool>,
    pump_signal: Arc<PumpSignal>,
    pump_thread: Option<thread::JoinHandle<()>>,
}

impl ActiveWatch {
    fn can_record(&self) -> bool {
        self.state == DeviceStreamState::Live && self.description.is_some() && self.has_video_frames
    }

    fn project_stream(&self) -> Value {
        let mut obj = serde_json::Map::with_capacity(5);
        obj.insert("deviceId".into(), Value::String(self.handle.clone()));
        obj.insert(
            "state".into(),
            Value::String(self.state.as_str().to_owned()),
        );
        if let Some(err) = &self.error {
            obj.insert("error".into(), Value::String(err.clone()));
        }
        if let Some(screen) = &self.screen {
            obj.insert("screen".into(), screen.to_json());
        }
        obj.insert("canRecord".into(), Value::Bool(self.can_record()));
        Value::Object(obj)
    }

    fn project_recording(&self) -> Value {
        match &self.recording {
            Some(rec) => json!({
                "deviceId": self.handle,
                "since": rec.since,
            }),
            None => Value::Null,
        }
    }
}

struct RowState {
    session_id: String,
    revision: u64,
    environment: Option<WireDeviceEnvironment>,
    items: Vec<WireDeviceItem>,
    handle_by_raw_id: HashMap<String, String>,
    raw_id_by_handle: HashMap<String, String>,
    devices_by_handle: HashMap<String, DeviceSnapshot>,
    watch: Option<ActiveWatch>,
}

struct LiveStreamEntry {
    driver: LiveDriver,
    screen: Option<DeviceScreen>,
    input: bool,
}

pub(super) struct ManagerConfig {
    pub(super) downloads_dir: PathBuf,
    pub(super) frame_interval_ms: u64,
    pub(super) list_poll_interval_ms: u64,
}

impl Default for ManagerConfig {
    fn default() -> Self {
        Self {
            downloads_dir: default_downloads_dir(),
            frame_interval_ms: DEFAULT_FRAME_INTERVAL_MS,
            list_poll_interval_ms: LIST_POLL_INTERVAL_MS,
        }
    }
}

struct AgentActionSlot {
    id: u64,
    raw_id: String,
    session_id: String,
    in_flight: bool,
    cancel_fn: Arc<dyn Fn() + Send + Sync>,
    interrupted_by_user: Arc<AtomicBool>,
}

pub(in super::super) struct AgentControl {
    inner: Arc<Mutex<ManagerCore>>,
    wake: Arc<Condvar>,
    raw_id: String,
    session_id: String,
    agent_name: String,
    action_id: u64,
    is_cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    interrupted_by_user: Arc<AtomicBool>,
}

impl AgentControl {
    // Revocation removes the slot under lock before callbacks cancel the
    // process token. An already approved worker must not reclaim it in between.
    fn registered(&self, core: &ManagerCore) -> bool {
        core.agent_actions.iter().any(|slot| {
            slot.id == self.action_id
                && slot.raw_id == self.raw_id
                && slot.session_id == self.session_id
        })
    }

    fn was_interrupted_by_user(&self) -> bool {
        self.interrupted_by_user.load(Ordering::Acquire)
    }

    fn cancelled(&self) -> bool {
        (self.is_cancelled)()
    }

    pub(in super::super) fn map_error(&self, err: &'static str) -> &'static str {
        if err == "cancelled" && self.was_interrupted_by_user() {
            "user_has_control"
        } else {
            err
        }
    }

    pub(in super::super) fn check_active(&self) -> ResultOf<()> {
        if self.was_interrupted_by_user() {
            return Err("user_has_control");
        }
        if self.cancelled() {
            return Err("cancelled");
        }
        let core = self.inner.lock().map_err(|_| "request_failed")?;
        if core.closed || !self.registered(&core) {
            return Err("cancelled");
        }
        if core
            .leases
            .get(&self.raw_id)
            .is_some_and(|holder| holder != &self.session_id)
        {
            return Err("device_busy");
        }
        if core.controls.get(&self.raw_id).is_some_and(|ctrl| {
            ctrl.session_id() == self.session_id && ctrl.kind() != DeviceControlKind::Agent
        }) {
            return Err("user_has_control");
        }
        Ok(())
    }

    pub(in super::super) fn still_owned(&self) -> bool {
        if self.was_interrupted_by_user() || self.cancelled() {
            return false;
        }
        self.inner.lock().ok().is_some_and(|core| {
            !core.closed
                && self.registered(&core)
                && core.leases.get(&self.raw_id).map(String::as_str)
                    == Some(self.session_id.as_str())
                && core.controls.get(&self.raw_id).is_none_or(|ctrl| {
                    ctrl.session_id() == self.session_id && ctrl.kind() == DeviceControlKind::Agent
                })
        })
    }

    pub(in super::super) fn begin_action(&self, allow_wait: bool) -> ResultOf<()> {
        if self.was_interrupted_by_user() {
            return Err("user_has_control");
        }
        if self.cancelled() {
            return Err("cancelled");
        }
        let (tx, outgoing) = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            let deadline = Instant::now() + Duration::from_millis(core.control_wait_ms);
            loop {
                if self.was_interrupted_by_user() {
                    return Err("user_has_control");
                }
                if self.cancelled() || core.closed || !self.registered(&core) {
                    return Err("cancelled");
                }
                if core
                    .leases
                    .get(&self.raw_id)
                    .is_some_and(|holder| holder != &self.session_id)
                {
                    return Err("device_busy");
                }
                match core.controls.get(&self.raw_id) {
                    Some(ControlEntry::You { session_id, .. })
                        if session_id == &self.session_id =>
                    {
                        if !allow_wait {
                            return Err("user_has_control");
                        }
                        let Some(remaining) = deadline.checked_duration_since(Instant::now())
                        else {
                            return Err("user_has_control");
                        };
                        let step = remaining.min(Duration::from_millis(50));
                        let (next, _) = self
                            .wake
                            .wait_timeout(core, step)
                            .unwrap_or_else(|e| e.into_inner());
                        core = next;
                        continue;
                    }
                    Some(other) if other.session_id() != self.session_id => {
                        return Err("device_busy");
                    }
                    _ => break,
                }
            }
            if core.agent_actions.iter().any(|slot| {
                slot.id != self.action_id && slot.raw_id == self.raw_id && slot.in_flight
            }) {
                return Err("device_busy");
            }
            if let Some(slot) = core
                .agent_actions
                .iter_mut()
                .find(|slot| slot.id == self.action_id)
            {
                slot.in_flight = true;
            } else {
                return Err("cancelled");
            }
            let mut outgoing = Vec::new();
            if core.leases.get(&self.raw_id).map(String::as_str) == Some(self.session_id.as_str())
                && !core.controls.contains_key(&self.raw_id)
            {
                core.controls.insert(
                    self.raw_id.clone(),
                    ControlEntry::Agent {
                        session_id: self.session_id.clone(),
                        agent_name: Some(self.agent_name.clone()),
                    },
                );
                core.last_list_signature = core.compute_list_signature();
                let mut affected = HashSet::new();
                affected.insert(self.session_id.clone());
                outgoing = DeviceManager::collect_row_changes_locked(
                    &mut core,
                    None,
                    None,
                    Some(&affected),
                );
            }
            (core.responses.clone(), outgoing)
        };
        if let Some(tx) = tx {
            for (rid, payload) in outgoing {
                DeviceManager::emit_row(&tx, rid, payload);
            }
        }
        Ok(())
    }

    pub(in super::super) fn claim_lease(&self) -> ResultOf<()> {
        self.check_active()?;
        let (tx, outgoing) = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            if self.was_interrupted_by_user() {
                return Err("user_has_control");
            }
            if self.cancelled() || core.closed || !self.registered(&core) {
                return Err("cancelled");
            }
            if core.controls.get(&self.raw_id).is_some_and(|ctrl| {
                ctrl.session_id() == self.session_id && ctrl.kind() != DeviceControlKind::Agent
            }) {
                return Err("user_has_control");
            }
            let mut newly_opened = false;
            match core.leases.get(&self.raw_id).map(String::as_str) {
                Some(holder) if holder != self.session_id => return Err("device_busy"),
                Some(_) => {}
                None => {
                    core.check_room(&self.raw_id, &self.session_id)?;
                    core.leases
                        .insert(self.raw_id.clone(), self.session_id.clone());
                    core.unchecked.remove(&self.raw_id);
                    core.bump_generation(&self.raw_id);
                    core.save_leases();
                    if let Some(error) = core.lease_write_error {
                        core.leases.remove(&self.raw_id);
                        return Err(error);
                    }
                    newly_opened = true;
                }
            }
            let mut control_changed = false;
            if !core.controls.contains_key(&self.raw_id) {
                core.controls.insert(
                    self.raw_id.clone(),
                    ControlEntry::Agent {
                        session_id: self.session_id.clone(),
                        agent_name: Some(self.agent_name.clone()),
                    },
                );
                control_changed = true;
            }
            let outgoing = if newly_opened || control_changed {
                core.last_list_signature = core.compute_list_signature();
                let mut affected = HashSet::new();
                affected.insert(self.session_id.clone());
                let opened =
                    newly_opened.then_some((self.session_id.as_str(), self.raw_id.as_str()));
                DeviceManager::collect_row_changes_locked(&mut core, None, opened, Some(&affected))
            } else {
                Vec::new()
            };
            (core.responses.clone(), outgoing)
        };
        if let Some(tx) = tx {
            for (rid, payload) in outgoing {
                DeviceManager::emit_row(&tx, rid, payload);
            }
        }
        Ok(())
    }

    pub(in super::super) fn emit_act(&self, pixel_point: Option<(f64, f64)>) {
        let (tx, events) = {
            let Ok(core) = self.inner.lock() else {
                return;
            };
            if core.closed
                || !self.registered(&core)
                || self.cancelled()
                || self.was_interrupted_by_user()
            {
                return;
            }
            let screen = core
                .live_streams
                .get(&self.raw_id)
                .and_then(|live| live.screen.as_ref())
                .or_else(|| {
                    core.rows.values().find_map(|row| {
                        row.watch
                            .as_ref()
                            .filter(|w| w.raw_id == self.raw_id)
                            .and_then(|w| w.screen.as_ref())
                    })
                });
            let normalized = pixel_point.and_then(|(px, py)| {
                let s = screen?;
                if s.width == 0 || s.height == 0 {
                    return None;
                }
                let sideways = matches!(
                    s.orientation,
                    DeviceOrientation::LandscapeLeft | DeviceOrientation::LandscapeRight
                );
                let shown_w = f64::from(if sideways {
                    s.width.max(s.height)
                } else {
                    s.width.min(s.height)
                });
                let shown_h = f64::from(if sideways {
                    s.width.min(s.height)
                } else {
                    s.width.max(s.height)
                });
                let fx = px / shown_w;
                let fy = py / shown_h;
                ((0.0..=1.0).contains(&fx) && (0.0..=1.0).contains(&fy)).then_some((fx, fy))
            });
            let events: Vec<(usize, Value)> = core
                .rows
                .iter()
                .filter_map(|(&rid, row)| {
                    let watch = row.watch.as_ref()?;
                    if watch.raw_id != self.raw_id {
                        return None;
                    }
                    watch.pump_signal.notify();
                    let at_val = normalized
                        .map(|(x, y)| json!({ "x": x, "y": y }))
                        .unwrap_or(Value::Null);
                    Some((
                        rid,
                        json!({
                            "event": "act",
                            "session": watch.session_id,
                            "deviceId": watch.handle,
                            "at": at_val,
                        }),
                    ))
                })
                .collect();
            (core.responses.clone(), events)
        };
        if let Some(tx) = tx {
            for (rid, payload) in events {
                DeviceManager::emit_row(&tx, rid, payload);
            }
        }
    }

    pub(in super::super) fn release_lease(&self) -> ResultOf<bool> {
        let mut pumps = Vec::new();
        let mut drivers = Vec::new();
        let mut cancels = Vec::new();
        let (released, tx, outgoing) = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.closed || !self.registered(&core) || self.cancelled() {
                return Err("cancelled");
            }
            if self.was_interrupted_by_user() {
                return Err("user_has_control");
            }
            match core.leases.get(&self.raw_id).map(String::as_str) {
                Some(holder) if holder != self.session_id => return Err("device_busy"),
                None => return Ok(false),
                Some(_) => {}
            }
            core.leases.remove(&self.raw_id);
            core.unchecked.remove(&self.raw_id);
            core.booted.remove(&self.raw_id);
            core.controls.remove(&self.raw_id);
            core.bump_generation(&self.raw_id);
            core.save_leases();

            let mut idx = 0;
            while idx < core.agent_actions.len() {
                if core.agent_actions[idx].id != self.action_id
                    && core.agent_actions[idx].raw_id == self.raw_id
                    && core.agent_actions[idx].session_id == self.session_id
                {
                    cancels.push(core.agent_actions.swap_remove(idx).cancel_fn);
                } else {
                    idx += 1;
                }
            }

            let mut outgoing = Vec::new();
            let watched_rows: Vec<(usize, String)> = core
                .rows
                .iter()
                .filter_map(|(&rid, row)| {
                    row.watch
                        .as_ref()
                        .filter(|w| w.raw_id == self.raw_id)
                        .map(|w| (rid, w.session_id.clone()))
                })
                .collect();
            for (rid, sid) in watched_rows {
                let (pump, _, had_rec) = core.detach_watch_for_row(rid);
                if let Some(h) = pump {
                    pumps.push(h);
                }
                if had_rec {
                    outgoing.push((
                        rid,
                        json!({
                            "event": "recording",
                            "session": sid,
                            "recording": Value::Null,
                        }),
                    ));
                }
            }
            if !core.any_row_watches(&self.raw_id)
                && let Some(entry) = core.live_streams.remove(&self.raw_id)
            {
                drivers.push(entry.driver);
            }
            core.last_list_signature = core.compute_list_signature();
            let mut affected = HashSet::new();
            affected.insert(self.session_id.clone());
            outgoing.extend(DeviceManager::collect_row_changes_locked(
                &mut core,
                None,
                None,
                Some(&affected),
            ));
            self.wake.notify_all();
            (
                core.lease_write_error.map_or(Ok(true), Err),
                core.responses.clone(),
                outgoing,
            )
        };
        for cancel in cancels {
            cancel();
        }
        for h in pumps {
            let _ = h.join();
        }
        for mut drv in drivers {
            drv.stop();
        }
        if let Some(tx) = tx {
            for (rid, payload) in outgoing {
                DeviceManager::emit_row(&tx, rid, payload);
            }
        }
        released
    }
}

impl Drop for AgentControl {
    fn drop(&mut self) {
        let mut core = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        core.agent_actions.retain(|slot| slot.id != self.action_id);
        self.wake.notify_all();
    }
}

struct ManagerCore {
    profile_dir: Option<PathBuf>,
    leases_loaded: bool,
    lease_write_error: Option<&'static str>,
    closed: bool,
    revision_counter: u64,
    cached_environment: Option<WireDeviceEnvironment>,
    found: HashMap<String, FoundDevice>,
    leases: HashMap<String, String>,
    unchecked: HashMap<String, Option<i64>>,
    booted: HashMap<String, String>,
    lease_generations: HashMap<String, u64>,
    controls: HashMap<String, ControlEntry>,
    control_wait_ms: u64,
    next_action_id: u64,
    agent_actions: Vec<AgentActionSlot>,
    live_streams: HashMap<String, LiveStreamEntry>,
    rows: HashMap<usize, RowState>,
    list_watchers: HashSet<usize>,
    session_metas: HashMap<String, SessionMeta>,
    last_list_signature: String,
    responses: Option<Sender<Event>>,
    poll_stop: Option<Arc<AtomicBool>>,
    poll_signal: Option<Arc<PumpSignal>>,
    poll_thread: Option<thread::JoinHandle<()>>,
    config: ManagerConfig,
}

impl ManagerCore {
    fn new(config: ManagerConfig) -> Self {
        Self {
            profile_dir: None,
            leases_loaded: false,
            lease_write_error: None,
            closed: false,
            revision_counter: 0,
            cached_environment: None,
            found: HashMap::new(),
            leases: HashMap::new(),
            unchecked: HashMap::new(),
            booted: HashMap::new(),
            lease_generations: HashMap::new(),
            controls: HashMap::new(),
            control_wait_ms: CONTROL_WAIT_MS,
            next_action_id: 0,
            agent_actions: Vec::new(),
            live_streams: HashMap::new(),
            rows: HashMap::new(),
            list_watchers: HashSet::new(),
            session_metas: HashMap::new(),
            last_list_signature: String::new(),
            responses: None,
            poll_stop: None,
            poll_signal: None,
            poll_thread: None,
            config,
        }
    }

    fn bump_generation(&mut self, raw_id: &str) -> u64 {
        let next = self
            .lease_generations
            .get(raw_id)
            .copied()
            .unwrap_or(0)
            .saturating_add(1);
        self.lease_generations.insert(raw_id.to_owned(), next);
        next
    }

    fn load_leases_once(&mut self, profile: &Path) {
        if self.leases_loaded && self.profile_dir.as_deref() == Some(profile) {
            return;
        }
        self.profile_dir = Some(profile.to_owned());
        self.leases_loaded = true;
        self.lease_write_error = None;
        let parsed = match super::super::access::read_device_leases(profile) {
            Ok(Some(parsed)) => parsed,
            Ok(None) => return,
            Err(code) => {
                eprintln!("Could not restore device leases ({code})");
                self.leases_loaded = false;
                self.lease_write_error = Some(code);
                return;
            }
        };
        if let Some(leases) = parsed.get("leases").and_then(Value::as_object) {
            for (raw_id, session) in leases {
                if is_valid_raw_device_id(raw_id)
                    && let Some(sid) = session.as_str()
                    && super::protocol::is_valid_session_id(sid)
                {
                    self.leases.insert(raw_id.clone(), sid.to_owned());
                    self.unchecked.insert(raw_id.clone(), None);
                }
            }
        }
        if let Some(booted) = parsed.get("booted").and_then(Value::as_object) {
            for (raw_id, down) in booted {
                if is_valid_raw_device_id(raw_id)
                    && let Some(down_id) = down.as_str()
                    && is_valid_raw_device_id(down_id)
                {
                    self.booted.insert(raw_id.clone(), down_id.to_owned());
                }
            }
        }
    }

    fn save_leases(&mut self) {
        if !self.leases_loaded {
            return;
        }
        let Some(profile) = self.profile_dir.as_deref() else {
            return;
        };
        let payload = json!({
            "leases": self.leases,
            "booted": self.booted,
        });
        self.lease_write_error = super::super::access::write_device_leases(profile, &payload).err();
        if let Some(code) = self.lease_write_error {
            eprintln!("Could not persist device leases ({code})");
        }
    }

    fn check_room(&self, raw_id: &str, session_id: &str) -> ResultOf<()> {
        if self.leases.get(raw_id).map(String::as_str) == Some(session_id) {
            return Ok(());
        }
        let held = self
            .leases
            .values()
            .filter(|holder| holder.as_str() == session_id)
            .count();
        if held >= SESSION_DEVICE_LIMIT {
            return Err("session_busy");
        }
        Ok(())
    }

    fn allocate_handle(
        existing: &HashMap<String, String>,
        reserved: &HashMap<String, String>,
    ) -> ResultOf<String> {
        for _ in 0..8 {
            let candidate = generate_opaque_handle()?;
            if !existing.contains_key(&candidate) && !reserved.contains_key(&candidate) {
                return Ok(candidate);
            }
        }
        Err("request_failed")
    }

    fn holder_meta(
        &self,
        raw_session_id: Option<&str>,
        holder: DeviceHolder,
    ) -> (Option<String>, Option<String>) {
        if holder != DeviceHolder::Other {
            return (None, None);
        }
        let Some(sid) = raw_session_id.filter(|s| !s.is_empty()) else {
            return (None, None);
        };
        let Some(meta) = self.session_metas.get(sid) else {
            return (None, Some("unknown".to_owned()));
        };
        let title = meta
            .title
            .as_deref()
            .map(|t| sanitize_single_line(t, MAX_HOLDER_TITLE_CHARS))
            .filter(|t| !t.is_empty());
        let status = if meta.archived {
            "archived".to_owned()
        } else if !meta.status.is_empty() {
            meta.status.clone()
        } else {
            "unknown".to_owned()
        };
        (title, Some(status))
    }

    fn apply_found_list(&mut self, found_list: Vec<FoundDevice>, now: i64) -> bool {
        let mut next_found = HashMap::with_capacity(found_list.len());
        for dev in found_list {
            if is_valid_raw_device_id(&dev.id) {
                next_found.insert(dev.id.clone(), dev);
            }
        }
        self.found = next_found;

        // Forget host-booted flags for virtual devices that shut down externally.
        let mut dirty = false;
        let booted_entries: Vec<(String, String)> = self
            .booted
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (raw_id, down_id) in booted_entries {
            if let Some(down_dev) = self.found.get(&down_id)
                && down_dev.state == DeviceState::Shutdown
                && (down_id == raw_id || !self.found.contains_key(&raw_id))
            {
                self.booted.remove(&raw_id);
                dirty = true;
            }
        }

        // Release persisted unchecked leases for stopped/missing virtual devices after grace period.
        let unchecked_ids: Vec<(String, Option<i64>)> = self
            .unchecked
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        for (raw_id, missed_at) in unchecked_ids {
            let virtual_dev = raw_id.starts_with("ios-sim:")
                || raw_id.starts_with("avd:")
                || raw_id.starts_with("android:emulator-");
            if !virtual_dev || !self.leases.contains_key(&raw_id) {
                self.unchecked.remove(&raw_id);
                continue;
            }
            match self.found.get(&raw_id) {
                None => {
                    if let Some(first) = missed_at {
                        if now.saturating_sub(first) < UNLISTED_GRACE_MS {
                            continue;
                        }
                    } else {
                        self.unchecked.insert(raw_id, Some(now));
                        continue;
                    }
                    self.unchecked.remove(&raw_id);
                    self.leases.remove(&raw_id);
                    self.controls.remove(&raw_id);
                    self.bump_generation(&raw_id);
                    dirty = true;
                }
                Some(dev) if dev.state == DeviceState::Shutdown => {
                    self.unchecked.remove(&raw_id);
                    self.leases.remove(&raw_id);
                    self.controls.remove(&raw_id);
                    self.bump_generation(&raw_id);
                    dirty = true;
                }
                Some(_) => {
                    self.unchecked.remove(&raw_id);
                }
            }
        }

        if dirty {
            self.save_leases();
        }
        dirty
    }

    fn sorted_found(&self) -> Vec<&FoundDevice> {
        let mut list: Vec<&FoundDevice> = self.found.values().collect();
        list.sort_by(|a, b| {
            let rank = |d: &FoundDevice| -> u8 {
                let held = self.leases.contains_key(&d.id);
                let running = matches!(d.state, DeviceState::Booted | DeviceState::Connected);
                match (held, running, d.kind) {
                    (true, true, _) => 0,
                    (true, false, _) => 1,
                    (false, true, DeviceKind::Physical) => 2,
                    (false, true, _) => 3,
                    (false, false, _) => 4,
                }
            };
            rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name))
        });
        list
    }

    fn project_row_snapshot(
        &mut self,
        row_id: usize,
        session_id: &str,
        environment: WireDeviceEnvironment,
    ) -> ResultOf<(WireDeviceEnvironment, Vec<WireDeviceItem>, u64)> {
        let existing_handles = self
            .rows
            .get(&row_id)
            .map(|r| (r.handle_by_raw_id.clone(), r.raw_id_by_handle.clone()))
            .unwrap_or_default();

        let mut next_handle_by_raw = HashMap::new();
        let mut next_raw_by_handle = HashMap::new();
        let mut next_devices_by_handle = HashMap::new();
        let mut items = Vec::new();
        let mut seen_raw = HashSet::new();

        let ordered: Vec<FoundDevice> = self.sorted_found().into_iter().cloned().collect();
        for found in ordered {
            if items.len() >= MAX_DEVICES {
                break;
            }
            if !is_valid_raw_device_id(&found.id) || !seen_raw.insert(found.id.clone()) {
                continue;
            }
            let handle = match existing_handles.0.get(&found.id) {
                Some(h) if !next_raw_by_handle.contains_key(h) => h.clone(),
                _ => Self::allocate_handle(&existing_handles.1, &next_raw_by_handle)?,
            };
            next_handle_by_raw.insert(found.id.clone(), handle.clone());
            next_raw_by_handle.insert(handle.clone(), found.id.clone());

            let lease_holder = self.leases.get(&found.id).map(String::as_str);
            let holder = match lease_holder {
                None | Some("") => DeviceHolder::Free,
                Some(h) if h == session_id => DeviceHolder::Here,
                Some(_) => DeviceHolder::Other,
            };
            let (control, agent_name) = if holder == DeviceHolder::Here {
                match self.controls.get(&found.id) {
                    Some(entry) if entry.session_id() == session_id => (
                        entry.kind(),
                        entry
                            .agent_name()
                            .map(|a| sanitize_single_line(a, MAX_AGENT_NAME_CHARS))
                            .filter(|a| !a.is_empty()),
                    ),
                    _ => (DeviceControlKind::Idle, None),
                }
            } else {
                (DeviceControlKind::Idle, None)
            };
            let problems = sanitize_problems(&found.problems);
            let live_input = self
                .live_streams
                .get(&found.id)
                .is_some_and(|live| live.input);
            let input = holder == DeviceHolder::Here && live_input;
            let booted_by_host = self.booted.contains_key(&found.id);
            let name = safe_device_name(&found.name, &found.id, found.platform, found.kind);
            let os_version = found
                .os_version
                .as_deref()
                .map(|v| sanitize_single_line(v, MAX_OS_VERSION_CHARS))
                .filter(|v| !v.is_empty());
            let (holder_title, holder_status) = self.holder_meta(lease_holder, holder);

            next_devices_by_handle.insert(
                handle.clone(),
                DeviceSnapshot {
                    raw_id: found.id.clone(),
                    name: name.clone(),
                    kind: found.kind,
                    holder,
                    state: found.state,
                    input,
                    control,
                    problems: problems.clone(),
                },
            );
            items.push(WireDeviceItem {
                id: handle,
                name,
                platform: found.platform,
                kind: found.kind,
                state: found.state,
                os_version,
                holder,
                holder_title,
                holder_status,
                booted_by_host,
                input,
                control,
                agent_name,
                problems,
            });
        }

        self.revision_counter = self.revision_counter.saturating_add(1);
        let revision = self.revision_counter;
        self.cached_environment = Some(environment.clone());

        let row = self.rows.entry(row_id).or_insert_with(|| RowState {
            session_id: session_id.to_owned(),
            revision: 0,
            environment: None,
            items: Vec::new(),
            handle_by_raw_id: HashMap::new(),
            raw_id_by_handle: HashMap::new(),
            devices_by_handle: HashMap::new(),
            watch: None,
        });
        row.session_id = session_id.to_owned();
        row.revision = revision;
        row.environment = Some(environment.clone());
        row.items = items.clone();
        row.handle_by_raw_id = next_handle_by_raw;
        row.raw_id_by_handle = next_raw_by_handle;
        row.devices_by_handle = next_devices_by_handle;

        Ok((environment, items, revision))
    }

    fn resolve_handle(&self, row_id: usize, handle: &str) -> ResultOf<DeviceSnapshot> {
        if !is_valid_opaque_handle(handle) {
            return Err("not_found");
        }
        let row = self.rows.get(&row_id).ok_or("conflict")?;
        let snap = row.devices_by_handle.get(handle).ok_or("not_found")?;
        if row.raw_id_by_handle.get(handle).map(String::as_str) != Some(snap.raw_id.as_str()) {
            return Err("not_found");
        }
        Ok(snap.clone())
    }

    fn rebind_handle(&mut self, row_id: usize, handle: &str, old_raw_id: &str, new_raw_id: &str) {
        if old_raw_id == new_raw_id {
            return;
        }
        let Some(row) = self.rows.get_mut(&row_id) else {
            return;
        };
        if row.handle_by_raw_id.contains_key(new_raw_id) {
            return;
        }
        if row.handle_by_raw_id.get(old_raw_id).map(String::as_str) == Some(handle) {
            row.handle_by_raw_id.remove(old_raw_id);
        }
        row.handle_by_raw_id
            .insert(new_raw_id.to_owned(), handle.to_owned());
        row.raw_id_by_handle
            .insert(handle.to_owned(), new_raw_id.to_owned());
    }

    fn cached_snapshot_response(&self, action: &str, row_id: usize, session_id: &str) -> Value {
        let row = self.rows.get(&row_id);
        let revision = row
            .map(|r| r.revision)
            .filter(|r| *r >= 1)
            .unwrap_or_else(|| self.revision_counter.saturating_add(1).max(1));
        let env = row
            .and_then(|r| r.environment.as_ref())
            .or(self.cached_environment.as_ref())
            .cloned()
            .unwrap_or_default();
        let devices: Vec<Value> = row
            .map(|r| r.items.iter().map(WireDeviceItem::to_json).collect())
            .unwrap_or_default();
        json!({
            "action": action,
            "session": session_id,
            "revision": revision,
            "environment": env.to_json(),
            "devices": devices,
        })
    }

    fn detach_watch_for_row(
        &mut self,
        row_id: usize,
    ) -> (Option<thread::JoinHandle<()>>, Option<String>, bool) {
        let Some(row) = self.rows.get_mut(&row_id) else {
            return (None, None, false);
        };
        let Some(mut watch) = row.watch.take() else {
            return (None, None, false);
        };
        let had_recording = watch.recording.is_some();
        watch.recording = None;
        watch.pump_stop.store(true, Ordering::Release);
        watch.pump_signal.notify();
        (watch.pump_thread.take(), Some(watch.raw_id), had_recording)
    }

    fn any_row_watches(&self, raw_id: &str) -> bool {
        self.rows
            .values()
            .any(|row| row.watch.as_ref().is_some_and(|w| w.raw_id == raw_id))
    }

    fn compute_list_signature(&self) -> String {
        let mut entries: Vec<Value> = self
            .sorted_found()
            .into_iter()
            .map(|f| {
                let holder = self.leases.get(&f.id);
                let holder_meta = holder.and_then(|sid| self.session_metas.get(sid));
                let control = self.controls.get(&f.id).map(ControlEntry::kind);
                let input = self.live_streams.get(&f.id).is_some_and(|l| l.input);
                json!({
                    "id": f.id,
                    "name": f.name,
                    "state": f.state.as_str(),
                    "os": f.os_version,
                    "holder": holder,
                    "holderTitle": holder_meta.and_then(|m| m.title.as_deref()),
                    "holderStatus": holder_meta.map(|m| m.status.as_str()),
                    "control": control.map(DeviceControlKind::as_str),
                    "input": input,
                    "booted": self.booted.contains_key(&f.id),
                    "problems": f.problems,
                })
            })
            .collect();
        if entries.len() > MAX_DEVICES {
            entries.truncate(MAX_DEVICES);
        }
        Value::Array(entries).to_string()
    }
}

pub(super) struct DeviceManager {
    inner: Arc<Mutex<ManagerCore>>,
    wake: Arc<Condvar>,
    backend: Arc<dyn DeviceBackend>,
}

impl Default for DeviceManager {
    fn default() -> Self {
        Self::with_backend(Arc::new(RealBackend::new()), ManagerConfig::default())
    }
}

impl DeviceManager {
    pub(super) fn with_backend(backend: Arc<dyn DeviceBackend>, config: ManagerConfig) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ManagerCore::new(config))),
            wake: Arc::new(Condvar::new()),
            backend,
        }
    }

    pub(super) fn emit_row(tx: &Sender<Event>, row_id: usize, payload: Value) {
        if tx.is_closed() {
            return;
        }
        let frame = json!({
            "v": VERSION,
            "op": "service",
            "id": row_id,
            "service": "devices",
            "token": 0,
            "data": payload,
        });
        if let Ok(response) = serde_json::from_value::<Response>(frame) {
            let _ = tx.try_send(Ok(response));
        }
    }

    fn collect_row_changes_locked(
        core: &mut ManagerCore,
        skip_row: Option<usize>,
        opened_for: Option<(&str, &str)>,
        affected_sessions: Option<&HashSet<String>>,
    ) -> Vec<(usize, Value)> {
        let env = core.cached_environment.clone().unwrap_or_default();
        let target_rows: Vec<(usize, String)> = core
            .rows
            .iter()
            .filter(|&(&rid, row)| {
                if Some(rid) == skip_row {
                    return false;
                }
                core.list_watchers.contains(&rid)
                    || row.watch.is_some()
                    || opened_for.is_some_and(|(sid, _)| row.session_id == sid)
                    || affected_sessions.is_some_and(|set| set.contains(&row.session_id))
            })
            .map(|(&rid, row)| (rid, row.session_id.clone()))
            .collect();
        let mut outgoing = Vec::with_capacity(target_rows.len());
        for (rid, sid) in target_rows {
            if let Ok((e, devs, rev)) = core.project_row_snapshot(rid, &sid, env.clone()) {
                let devices_json: Vec<Value> = devs.iter().map(WireDeviceItem::to_json).collect();
                let env_json = e.to_json();
                if let Some((open_sid, open_raw_id)) = opened_for
                    && sid == open_sid
                    && let Some(handle) = core
                        .rows
                        .get(&rid)
                        .and_then(|r| r.handle_by_raw_id.get(open_raw_id).cloned())
                {
                    outgoing.push((
                        rid,
                        json!({
                            "event": "opened",
                            "session": sid,
                            "revision": rev,
                            "deviceId": handle,
                            "environment": env_json,
                            "devices": devices_json,
                        }),
                    ));
                } else {
                    outgoing.push((
                        rid,
                        json!({
                            "event": "changed",
                            "session": sid,
                            "revision": rev,
                            "environment": env_json,
                            "devices": devices_json,
                        }),
                    ));
                }
            }
        }
        outgoing
    }

    fn broadcast_other_rows(&self, skip_row: usize, responses: &Sender<Event>) {
        let outgoing = {
            let Ok(mut core) = self.inner.lock() else {
                return;
            };
            if core.closed {
                return;
            }
            core.last_list_signature = core.compute_list_signature();
            Self::collect_row_changes_locked(&mut core, Some(skip_row), None, None)
        };
        for (rid, payload) in outgoing {
            Self::emit_row(responses, rid, payload);
        }
    }

    pub(super) fn raw_id_for_handle(&self, row_id: usize, handle: &str) -> Option<String> {
        let core = self.inner.lock().ok()?;
        core.rows
            .get(&row_id)?
            .raw_id_by_handle
            .get(handle)
            .cloned()
    }

    pub(super) fn owner(
        &self,
        session_id: &str,
        agent_name: &str,
        raw_id: &str,
        cancel: &CancelToken,
        responses: &Sender<Event>,
    ) -> ResultOf<AgentControl> {
        let cancel_tok = cancel.clone();
        let check_tok = cancel.clone();
        self.owner_with(
            session_id,
            agent_name,
            raw_id,
            Arc::new(move || cancel_tok.cancel()),
            Arc::new(move || check_tok.is_cancelled()),
            responses,
        )
    }

    fn owner_with(
        &self,
        session_id: &str,
        agent_name: &str,
        raw_id: &str,
        cancel_fn: Arc<dyn Fn() + Send + Sync>,
        is_cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
        responses: &Sender<Event>,
    ) -> ResultOf<AgentControl> {
        let mut core = self.inner.lock().map_err(|_| "request_failed")?;
        if core.closed {
            return Err("request_failed");
        }
        if core
            .leases
            .get(raw_id)
            .is_some_and(|holder| holder != session_id)
        {
            return Err("device_busy");
        }
        core.responses = Some(responses.clone());
        core.next_action_id = core.next_action_id.wrapping_add(1);
        let action_id = core.next_action_id;
        let interrupted_by_user = Arc::new(AtomicBool::new(false));
        core.agent_actions.push(AgentActionSlot {
            id: action_id,
            raw_id: raw_id.to_owned(),
            session_id: session_id.to_owned(),
            in_flight: false,
            cancel_fn,
            interrupted_by_user: interrupted_by_user.clone(),
        });
        Ok(AgentControl {
            inner: self.inner.clone(),
            wake: self.wake.clone(),
            raw_id: raw_id.to_owned(),
            session_id: session_id.to_owned(),
            agent_name: agent_name.to_owned(),
            action_id,
            is_cancelled,
            interrupted_by_user,
        })
    }

    pub(super) fn revoke_device_leases(
        &self,
        profile: &Path,
        session_id: Option<&str>,
        device_id: &str,
        responses: &Sender<Event>,
    ) -> Vec<String> {
        let mut matched_raw_ids = vec![device_id.to_owned()];
        let mut pumps = Vec::new();
        let mut drivers = Vec::new();
        let mut cancels = Vec::new();
        let mut outgoing = Vec::new();

        if let Ok(mut core) = self.inner.lock() {
            core.load_leases_once(profile);
            core.responses = Some(responses.clone());
            for (running_id, down_id) in &core.booted {
                if down_id == device_id && !matched_raw_ids.iter().any(|id| id == running_id) {
                    matched_raw_ids.push(running_id.clone());
                }
            }

            let mut changed = false;
            let mut affected_sessions: HashSet<String> = HashSet::new();
            if let Some(sid) = session_id {
                affected_sessions.insert(sid.to_owned());
            }

            for raw_id in &matched_raw_ids {
                let lease_matches = core
                    .leases
                    .get(raw_id)
                    .is_some_and(|holder| session_id.is_none_or(|sid| holder == sid));
                if lease_matches && let Some(holder) = core.leases.remove(raw_id) {
                    affected_sessions.insert(holder);
                    core.unchecked.remove(raw_id);
                    core.booted.remove(raw_id);
                    core.bump_generation(raw_id);
                    changed = true;
                }

                let ctrl_matches = core
                    .controls
                    .get(raw_id)
                    .is_some_and(|ctrl| session_id.is_none_or(|sid| ctrl.session_id() == sid));
                if ctrl_matches && let Some(ctrl) = core.controls.remove(raw_id) {
                    affected_sessions.insert(ctrl.session_id().to_owned());
                    core.bump_generation(raw_id);
                    changed = true;
                }

                let mut idx = 0;
                while idx < core.agent_actions.len() {
                    let slot = &core.agent_actions[idx];
                    if slot.raw_id == *raw_id && session_id.is_none_or(|sid| slot.session_id == sid)
                    {
                        cancels.push(core.agent_actions.swap_remove(idx).cancel_fn);
                    } else {
                        idx += 1;
                    }
                }

                let watched_rows: Vec<(usize, String)> = core
                    .rows
                    .iter()
                    .filter_map(|(&rid, row)| {
                        let watch = row.watch.as_ref()?;
                        let matches = watch.raw_id == *raw_id
                            && session_id.is_none_or(|sid| watch.session_id == sid);
                        matches.then(|| (rid, watch.session_id.clone()))
                    })
                    .collect();
                for (rid, sid) in watched_rows {
                    let (pump, _, had_rec) = core.detach_watch_for_row(rid);
                    if let Some(h) = pump {
                        pumps.push(h);
                    }
                    if had_rec {
                        outgoing.push((
                            rid,
                            json!({
                                "event": "recording",
                                "session": sid,
                                "recording": Value::Null,
                            }),
                        ));
                    }
                    affected_sessions.insert(sid);
                    changed = true;
                }

                if !core.any_row_watches(raw_id)
                    && !core.leases.contains_key(raw_id)
                    && let Some(live) = core.live_streams.remove(raw_id)
                {
                    drivers.push(live.driver);
                }
            }

            if changed {
                core.save_leases();
                core.last_list_signature = core.compute_list_signature();
                outgoing.extend(Self::collect_row_changes_locked(
                    &mut core,
                    None,
                    None,
                    Some(&affected_sessions),
                ));
            }
            self.wake.notify_all();
        }

        for cancel in cancels {
            cancel();
        }
        for handle in pumps {
            let _ = handle.join();
        }
        for mut drv in drivers {
            drv.stop();
        }
        for (rid, payload) in outgoing {
            Self::emit_row(responses, rid, payload);
        }
        matched_raw_ids
    }

    #[cfg(test)]
    pub(super) fn sync_context(
        &self,
        profile: &Path,
        sessions: HashMap<String, SessionMeta>,
        bound_rows: &HashMap<usize, String>,
        responses: &Sender<Event>,
    ) {
        self.sync_context_with_live(profile, sessions, None, bound_rows, responses);
    }

    pub(super) fn sync_context_with_live(
        &self,
        profile: &Path,
        sessions: HashMap<String, SessionMeta>,
        live_sessions: Option<&HashSet<String>>,
        bound_rows: &HashMap<usize, String>,
        responses: &Sender<Event>,
    ) {
        let mut threads_to_join = Vec::new();
        let mut drivers_to_stop = Vec::new();
        let mut shutdown_targets = Vec::new();
        let mut cancels = Vec::new();
        let mut outgoing = Vec::new();

        if let Ok(mut core) = self.inner.lock() {
            core.load_leases_once(profile);
            core.responses = Some(responses.clone());

            let mut ended_sessions: HashSet<String> = sessions
                .iter()
                .filter_map(|(id, meta)| meta.archived.then_some(id.clone()))
                .collect();
            let candidate_sids: HashSet<String> = core
                .leases
                .values()
                .cloned()
                .chain(core.controls.values().map(|c| c.session_id().to_owned()))
                .chain(core.rows.values().map(|r| r.session_id.clone()))
                .chain(core.agent_actions.iter().map(|a| a.session_id.clone()))
                .collect();
            for sid in candidate_sids {
                let deleted = match live_sessions {
                    Some(live) => !live.contains(&sid),
                    None => {
                        !sessions.is_empty()
                            && !sessions.contains_key(&sid)
                            && !bound_rows.values().any(|b| b == &sid)
                    }
                };
                if deleted {
                    ended_sessions.insert(sid);
                }
            }

            let prev_metas = std::mem::replace(&mut core.session_metas, sessions);
            let mut state_changed = core
                .leases
                .values()
                .any(|sid| prev_metas.get(sid) != core.session_metas.get(sid));
            let mut affected_sessions: HashSet<String> = HashSet::new();

            let stale_rows: Vec<usize> = core
                .rows
                .iter()
                .filter_map(|(&row_id, row)| {
                    let current = bound_rows.get(&row_id);
                    let invalid = current.map(String::as_str) != Some(row.session_id.as_str())
                        || ended_sessions.contains(&row.session_id);
                    invalid.then_some(row_id)
                })
                .collect();
            for row_id in stale_rows {
                let (pump, watched_raw_id, _) = core.detach_watch_for_row(row_id);
                if let Some(h) = pump {
                    threads_to_join.push(h);
                }
                core.list_watchers.remove(&row_id);
                core.rows.remove(&row_id);
                if let Some(raw_id) = watched_raw_id
                    && !core.any_row_watches(&raw_id)
                    && !core.leases.contains_key(&raw_id)
                    && let Some(live) = core.live_streams.remove(&raw_id)
                {
                    drivers_to_stop.push(live.driver);
                }
            }

            if !ended_sessions.is_empty() {
                let leased_ended: Vec<String> = core
                    .leases
                    .iter()
                    .filter_map(|(raw_id, sid)| {
                        ended_sessions.contains(sid).then_some(raw_id.clone())
                    })
                    .collect();
                let mut leases_dirty = false;
                for raw_id in leased_ended {
                    if let Some(sid) = core.leases.remove(&raw_id) {
                        affected_sessions.insert(sid);
                    }
                    core.unchecked.remove(&raw_id);
                    core.controls.remove(&raw_id);
                    core.bump_generation(&raw_id);
                    leases_dirty = true;
                    state_changed = true;
                    if let Some(live) = core.live_streams.remove(&raw_id) {
                        drivers_to_stop.push(live.driver);
                    }
                    if core.booted.remove(&raw_id).is_some()
                        && let Some(found) = core.found.get(&raw_id).cloned()
                    {
                        shutdown_targets.push(found);
                    }
                }
                if leases_dirty {
                    core.save_leases();
                }

                let mut idx = 0;
                while idx < core.agent_actions.len() {
                    if ended_sessions.contains(&core.agent_actions[idx].session_id) {
                        cancels.push(core.agent_actions.swap_remove(idx).cancel_fn);
                    } else {
                        idx += 1;
                    }
                }
            }

            // Clear per-turn controls once a session's turn is no longer running.
            let stale_controls: Vec<(String, String)> = core
                .controls
                .iter()
                .filter_map(|(raw_id, ctrl)| {
                    let sid = ctrl.session_id();
                    let in_flight = core.agent_actions.iter().any(|slot| {
                        slot.raw_id == *raw_id && slot.session_id == sid && slot.in_flight
                    });
                    if in_flight {
                        return None;
                    }
                    let turn_ended = ended_sessions.contains(sid)
                        || core
                            .session_metas
                            .get(sid)
                            .is_some_and(|meta| meta.status != "running");
                    turn_ended.then(|| (raw_id.clone(), sid.to_owned()))
                })
                .collect();
            if !stale_controls.is_empty() {
                for (raw_id, sid) in stale_controls {
                    core.controls.remove(&raw_id);
                    affected_sessions.insert(sid);
                }
                state_changed = true;
                self.wake.notify_all();
            }

            if state_changed {
                core.last_list_signature = core.compute_list_signature();
                outgoing = Self::collect_row_changes_locked(
                    &mut core,
                    None,
                    None,
                    Some(&affected_sessions),
                );
            }

            if core.list_watchers.is_empty()
                && let Some(handle) = Self::take_poller_locked(&mut core)
            {
                threads_to_join.push(handle);
            }
        }

        for cancel in cancels {
            cancel();
        }
        for handle in threads_to_join {
            let _ = handle.join();
        }
        for mut driver in drivers_to_stop {
            driver.stop();
        }
        for found in shutdown_targets {
            if let Err(code) = self.backend.shutdown_device(&found) {
                eprintln!("Failed to stop device at session end ({code})");
            }
        }
        for (rid, payload) in outgoing {
            Self::emit_row(responses, rid, payload);
        }
    }

    pub(super) fn handle(
        &self,
        row_id: usize,
        session_id: &str,
        request: ParsedRequest,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.closed {
                return Err("request_failed");
            }
        }

        match request {
            ParsedRequest::Ack { device_id, seq } => {
                return self.run_ack(row_id, session_id, &device_id, seq);
            }
            ParsedRequest::Unwatch { device_id } => {
                return self.run_unwatch(row_id, session_id, device_id.as_deref());
            }
            ParsedRequest::UnwatchList => {
                return self.run_unwatch_list(row_id, session_id);
            }
            ParsedRequest::List => {
                return self.run_list(row_id, session_id, "list", responses);
            }
            ParsedRequest::WatchList => {
                return self.run_watch_list(row_id, session_id, responses);
            }
            ParsedRequest::StopRecording { device_id } => {
                return self.run_stop_recording(row_id, session_id, device_id.as_deref());
            }
            _ => {}
        }

        // All remaining actions require matching row revision and a valid session-local handle.
        let (handle, revision) = match &request {
            ParsedRequest::Open {
                device_id,
                revision,
            }
            | ParsedRequest::Move {
                device_id,
                revision,
            }
            | ParsedRequest::Close {
                device_id,
                revision,
                ..
            }
            | ParsedRequest::Shutdown {
                device_id,
                revision,
            }
            | ParsedRequest::TakeOver {
                device_id,
                revision,
            }
            | ParsedRequest::HandBack {
                device_id,
                revision,
            }
            | ParsedRequest::Appearance {
                device_id,
                revision,
            }
            | ParsedRequest::SetAppearance {
                device_id,
                revision,
                ..
            }
            | ParsedRequest::Watch {
                device_id,
                revision,
            }
            | ParsedRequest::Capture {
                device_id,
                revision,
            }
            | ParsedRequest::SaveScreenshot {
                device_id,
                revision,
            }
            | ParsedRequest::StartRecording {
                device_id,
                revision,
            }
            | ParsedRequest::Input {
                device_id,
                revision,
                ..
            } => (device_id.clone(), *revision),
            _ => return Err("unsupported_op"),
        };

        let target = {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            let row = core.rows.get(&row_id).ok_or("conflict")?;
            if row.session_id != session_id || row.revision != revision {
                return Err("conflict");
            }
            core.resolve_handle(row_id, &handle)?
        };

        match request {
            ParsedRequest::Open { .. } => {
                self.run_open(row_id, session_id, &handle, &target, responses)
            }
            ParsedRequest::Move { .. } => {
                self.run_move(row_id, session_id, &handle, &target, responses)
            }
            ParsedRequest::Close { shutdown, .. } => {
                self.run_close(row_id, session_id, &target, shutdown, responses)
            }
            ParsedRequest::Shutdown { .. } => {
                self.run_shutdown(row_id, session_id, &handle, &target, responses)
            }
            ParsedRequest::TakeOver { .. } => {
                self.run_take_over(row_id, session_id, &target, responses)
            }
            ParsedRequest::HandBack { .. } => {
                self.run_hand_back(row_id, session_id, &target, responses)
            }
            ParsedRequest::Appearance { .. } => {
                self.run_appearance(row_id, session_id, &handle, &target)
            }
            ParsedRequest::SetAppearance { appearance, .. } => {
                self.run_set_appearance(row_id, session_id, &handle, &target, appearance)
            }
            ParsedRequest::Watch { .. } => {
                self.run_watch(row_id, session_id, &handle, &target, responses)
            }
            ParsedRequest::Capture { .. } => {
                self.run_capture(row_id, session_id, &handle, &target, responses)
            }
            ParsedRequest::SaveScreenshot { .. } => {
                self.run_save_screenshot(row_id, session_id, &handle, &target)
            }
            ParsedRequest::StartRecording { .. } => {
                self.run_start_recording(row_id, session_id, &handle, &target)
            }
            ParsedRequest::Input { input, .. } => {
                self.run_input(row_id, session_id, &target, input, responses)
            }
            _ => Err("unsupported_op"),
        }
    }

    fn fetch_snapshot(
        &self,
        row_id: usize,
        session_id: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<(WireDeviceEnvironment, Vec<WireDeviceItem>, u64)> {
        let now = now_ms();
        let env = self.backend.environment();
        let found_list = self.backend.list_devices(false, now)?;

        let mut pump_to_join = None;
        let mut emit_rec_stopped = false;
        let mut drivers_to_stop = Vec::new();

        let result = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.closed {
                return Err("request_failed");
            }
            core.apply_found_list(found_list, now);

            // Stop live drivers for vanished devices.
            let gone: Vec<String> = core
                .live_streams
                .keys()
                .filter(|id| !core.found.contains_key(*id))
                .cloned()
                .collect();
            for id in gone {
                if let Some(entry) = core.live_streams.remove(&id) {
                    drivers_to_stop.push(entry.driver);
                }
            }

            let projected = core.project_row_snapshot(row_id, session_id, env)?;
            core.last_list_signature = core.compute_list_signature();

            // Validate active watch still refers to a running device held here.
            let watch_invalid = core
                .rows
                .get(&row_id)
                .and_then(|r| {
                    let watch = r.watch.as_ref()?;
                    let current = r.devices_by_handle.get(&watch.handle);
                    let valid = current.is_some_and(|c| {
                        c.raw_id == watch.raw_id
                            && c.holder == DeviceHolder::Here
                            && is_running_device(c.state, &c.problems)
                    });
                    (!valid).then_some(())
                })
                .is_some();
            if watch_invalid {
                let (pump, _, had_rec) = core.detach_watch_for_row(row_id);
                pump_to_join = pump;
                emit_rec_stopped = had_rec;
            }
            projected
        };

        if let Some(h) = pump_to_join {
            let _ = h.join();
        }
        for mut drv in drivers_to_stop {
            drv.stop();
        }
        if emit_rec_stopped {
            Self::emit_row(
                responses,
                row_id,
                json!({ "event": "recording", "session": session_id, "recording": Value::Null }),
            );
        }
        Ok(result)
    }

    fn run_list(
        &self,
        row_id: usize,
        session_id: &str,
        action: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let (env, devices, revision) = self.fetch_snapshot(row_id, session_id, responses)?;
        let (stream, recording) = {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            let watch = core.rows.get(&row_id).and_then(|r| r.watch.as_ref());
            (
                watch.map(ActiveWatch::project_stream),
                watch
                    .map(ActiveWatch::project_recording)
                    .unwrap_or(Value::Null),
            )
        };
        let mut resp = json!({
            "action": action,
            "session": session_id,
            "revision": revision,
            "environment": env.to_json(),
            "devices": devices.iter().map(WireDeviceItem::to_json).collect::<Vec<_>>(),
            "recording": recording,
        });
        if let Some(st) = stream {
            resp["stream"] = st;
        }
        Ok(resp)
    }

    fn run_watch_list(
        &self,
        row_id: usize,
        session_id: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            core.list_watchers.insert(row_id);
            core.responses = Some(responses.clone());
            self.ensure_poller_locked(&mut core);
        }
        self.run_list(row_id, session_id, "watchList", responses)
    }

    fn run_unwatch_list(&self, row_id: usize, session_id: &str) -> ResultOf<Value> {
        let (resp, poller) = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            core.list_watchers.remove(&row_id);
            let poller = if core.list_watchers.is_empty() {
                Self::take_poller_locked(&mut core)
            } else {
                None
            };
            (
                core.cached_snapshot_response("unwatchList", row_id, session_id),
                poller,
            )
        };
        if let Some(handle) = poller {
            let _ = handle.join();
        }
        Ok(resp)
    }

    fn run_ack(&self, row_id: usize, session_id: &str, handle: &str, seq: u64) -> ResultOf<Value> {
        let mut core = self.inner.lock().map_err(|_| "request_failed")?;
        if let Some(row) = core.rows.get_mut(&row_id)
            && let Some(watch) = row.watch.as_mut()
            && watch.handle == handle
            && watch.session_id == session_id
        {
            watch.preview_acked_seq = watch.preview_acked_seq.max(seq);
            watch.pump_signal.notify();
        }
        Ok(core.cached_snapshot_response("ack", row_id, session_id))
    }

    fn run_unwatch(
        &self,
        row_id: usize,
        session_id: &str,
        handle: Option<&str>,
    ) -> ResultOf<Value> {
        let (resp, pump_thread, driver_to_stop) = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            let matches = core
                .rows
                .get(&row_id)
                .and_then(|r| r.watch.as_ref())
                .is_some_and(|w| handle.is_none_or(|h| w.handle == h));
            let (pump, raw_id) = if matches {
                let (pump, raw_id, _) = core.detach_watch_for_row(row_id);
                (pump, raw_id)
            } else {
                (None, None)
            };
            let driver_to_stop = raw_id.and_then(|id| {
                if !core.any_row_watches(&id) && !core.leases.contains_key(&id) {
                    core.live_streams.remove(&id).map(|e| e.driver)
                } else {
                    None
                }
            });
            let mut resp = core.cached_snapshot_response("unwatch", row_id, session_id);
            resp["recording"] = core
                .rows
                .get(&row_id)
                .and_then(|r| r.watch.as_ref())
                .map(ActiveWatch::project_recording)
                .unwrap_or(Value::Null);
            (resp, pump, driver_to_stop)
        };
        if let Some(h) = pump_thread {
            let _ = h.join();
        }
        if let Some(mut drv) = driver_to_stop {
            drv.stop();
        }
        Ok(resp)
    }

    fn run_open(
        &self,
        row_id: usize,
        session_id: &str,
        handle: &str,
        target: &DeviceSnapshot,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        if target.holder == DeviceHolder::Other {
            return Err("session_busy");
        }
        let (found, needs_boot, generation) = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            let found = core.found.get(&target.raw_id).cloned().ok_or("not_found")?;
            if let Some(holder) = core.leases.get(&target.raw_id)
                && holder.as_str() != session_id
            {
                return Err("session_busy");
            }
            core.check_room(&target.raw_id, session_id)?;
            core.leases
                .insert(target.raw_id.clone(), session_id.to_owned());
            core.unchecked.remove(&target.raw_id);
            let generation = core.bump_generation(&target.raw_id);
            let needs_boot = (found.kind == DeviceKind::Simulator
                && found.state != DeviceState::Booted)
                || (found.kind == DeviceKind::Emulator && found.state == DeviceState::Shutdown);
            if !needs_boot {
                core.save_leases();
            }
            (found, needs_boot, generation)
        };

        let opened_raw_id = if needs_boot {
            match self.backend.boot_device(&found) {
                Ok((new_raw_id, booted_by_host)) => {
                    let mut core = self.inner.lock().map_err(|_| "request_failed")?;
                    if core.closed
                        || core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id)
                        || core.lease_generations.get(&target.raw_id) != Some(&generation)
                    {
                        return Err("conflict");
                    }
                    if new_raw_id != target.raw_id {
                        core.leases.remove(&target.raw_id);
                        core.bump_generation(&target.raw_id);
                        // A worker can claim the live serial while the AVD is booting.
                        if core
                            .leases
                            .get(&new_raw_id)
                            .is_some_and(|holder| holder != session_id)
                        {
                            core.save_leases();
                            return Err("session_busy");
                        }
                        core.leases
                            .insert(new_raw_id.clone(), session_id.to_owned());
                        core.bump_generation(&new_raw_id);
                        core.unchecked.remove(&new_raw_id);
                        if booted_by_host {
                            core.booted
                                .insert(new_raw_id.clone(), target.raw_id.clone());
                        }
                        core.rebind_handle(row_id, handle, &target.raw_id, &new_raw_id);
                    } else if booted_by_host {
                        core.booted.insert(new_raw_id.clone(), new_raw_id.clone());
                    }
                    core.save_leases();
                    new_raw_id
                }
                Err(err) => {
                    if let Ok(mut core) = self.inner.lock() {
                        if core.leases.get(&target.raw_id).map(String::as_str) == Some(session_id)
                            && core.lease_generations.get(&target.raw_id) == Some(&generation)
                        {
                            core.leases.remove(&target.raw_id);
                            core.bump_generation(&target.raw_id);
                            core.save_leases();
                        }
                    }
                    return Err(err);
                }
            }
        } else {
            target.raw_id.clone()
        };

        let (env, devices, revision) = self.fetch_snapshot(row_id, session_id, responses)?;
        let target_handle = {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            core.rows
                .get(&row_id)
                .and_then(|r| r.handle_by_raw_id.get(&opened_raw_id).cloned())
                .unwrap_or_else(|| handle.to_owned())
        };
        self.broadcast_other_rows(row_id, responses);
        Ok(json!({
            "action": "open",
            "session": session_id,
            "revision": revision,
            "environment": env.to_json(),
            "devices": devices.iter().map(WireDeviceItem::to_json).collect::<Vec<_>>(),
            "targetDeviceId": target_handle,
        }))
    }

    fn run_move(
        &self,
        row_id: usize,
        session_id: &str,
        handle: &str,
        target: &DeviceSnapshot,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let mut cancels = Vec::new();
        let needs_open = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            if !core.leases.contains_key(&target.raw_id) {
                true
            } else {
                let current_holder = core.leases.get(&target.raw_id).cloned();
                if current_holder.as_deref() != Some(session_id) {
                    core.check_room(&target.raw_id, session_id)?;
                    core.controls.remove(&target.raw_id);
                    core.leases
                        .insert(target.raw_id.clone(), session_id.to_owned());
                    core.bump_generation(&target.raw_id);
                    core.save_leases();
                    let mut idx = 0;
                    while idx < core.agent_actions.len() {
                        if core.agent_actions[idx].raw_id == target.raw_id
                            && core.agent_actions[idx].session_id != session_id
                        {
                            cancels.push(core.agent_actions.swap_remove(idx).cancel_fn);
                        } else {
                            idx += 1;
                        }
                    }
                    self.wake.notify_all();
                }
                false
            }
        };
        for cancel in cancels {
            cancel();
        }
        if needs_open {
            let mut opened = self.run_open(row_id, session_id, handle, target, responses)?;
            opened["action"] = Value::String("move".to_owned());
            return Ok(opened);
        }

        // Detach any other row watching this device now that ownership moved.
        let pumps_to_join: Vec<thread::JoinHandle<()>> = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            let other_rows: Vec<usize> = core
                .rows
                .iter()
                .filter_map(|(&rid, r)| {
                    (rid != row_id && r.watch.as_ref().is_some_and(|w| w.raw_id == target.raw_id))
                        .then_some(rid)
                })
                .collect();
            other_rows
                .into_iter()
                .filter_map(|rid| core.detach_watch_for_row(rid).0)
                .collect()
        };
        for h in pumps_to_join {
            let _ = h.join();
        }

        let (env, devices, revision) = self.fetch_snapshot(row_id, session_id, responses)?;
        let target_handle = {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            core.rows
                .get(&row_id)
                .and_then(|r| r.handle_by_raw_id.get(&target.raw_id).cloned())
                .unwrap_or_else(|| handle.to_owned())
        };
        self.broadcast_other_rows(row_id, responses);
        Ok(json!({
            "action": "move",
            "session": session_id,
            "revision": revision,
            "environment": env.to_json(),
            "devices": devices.iter().map(WireDeviceItem::to_json).collect::<Vec<_>>(),
            "targetDeviceId": target_handle,
        }))
    }

    fn run_close(
        &self,
        row_id: usize,
        session_id: &str,
        target: &DeviceSnapshot,
        shutdown: bool,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        if target.holder != DeviceHolder::Here {
            return Err("operation_restricted");
        }
        let mut cancels = Vec::new();
        let (close_gen, should_shutdown, found_opt, pump_thread, driver_opt) = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id) {
                return Err("operation_restricted");
            }
            core.leases.remove(&target.raw_id);
            let close_gen = core.bump_generation(&target.raw_id);
            let was_booted = core.booted.remove(&target.raw_id).is_some();
            core.controls.remove(&target.raw_id);
            let mut idx = 0;
            while idx < core.agent_actions.len() {
                if core.agent_actions[idx].raw_id == target.raw_id
                    && core.agent_actions[idx].session_id == session_id
                {
                    cancels.push(core.agent_actions.swap_remove(idx).cancel_fn);
                } else {
                    idx += 1;
                }
            }
            self.wake.notify_all();
            core.save_leases();
            let pump = if core
                .rows
                .get(&row_id)
                .and_then(|r| r.watch.as_ref())
                .is_some_and(|w| w.raw_id == target.raw_id)
            {
                core.detach_watch_for_row(row_id).0
            } else {
                None
            };
            let drv = core.live_streams.remove(&target.raw_id).map(|e| e.driver);
            let found = core.found.get(&target.raw_id).cloned();
            (close_gen, shutdown || was_booted, found, pump, drv)
        };

        for cancel in cancels {
            cancel();
        }
        if let Some(h) = pump_thread {
            let _ = h.join();
        }
        if let Some(mut drv) = driver_opt {
            drv.stop();
        }
        if should_shutdown && let Some(found) = found_opt {
            let still_free = self.inner.lock().ok().is_some_and(|core| {
                !core.leases.contains_key(&target.raw_id)
                    && core.lease_generations.get(&target.raw_id).copied() == Some(close_gen)
            });
            if still_free
                && found.kind != DeviceKind::Physical
                && found.state != DeviceState::Shutdown
            {
                self.backend.shutdown_device(&found)?;
            }
        }

        let (env, devices, revision) = self.fetch_snapshot(row_id, session_id, responses)?;
        let recording = {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            core.rows
                .get(&row_id)
                .and_then(|r| r.watch.as_ref())
                .map(ActiveWatch::project_recording)
                .unwrap_or(Value::Null)
        };
        self.broadcast_other_rows(row_id, responses);
        Ok(json!({
            "action": "close",
            "session": session_id,
            "revision": revision,
            "environment": env.to_json(),
            "devices": devices.iter().map(WireDeviceItem::to_json).collect::<Vec<_>>(),
            "recording": recording,
        }))
    }

    fn run_shutdown(
        &self,
        row_id: usize,
        session_id: &str,
        handle: &str,
        target: &DeviceSnapshot,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        if target.holder != DeviceHolder::Here {
            return Err("operation_restricted");
        }
        if target.kind == DeviceKind::Physical {
            return Err("unsupported_op");
        }
        let (prev_here_handles, found, pump_thread, driver_opt, cancels, down_id, generation) = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id) {
                return Err("operation_restricted");
            }
            let prev_here: HashSet<String> = core
                .rows
                .get(&row_id)
                .map(|r| {
                    r.devices_by_handle
                        .iter()
                        .filter(|(_, d)| d.holder == DeviceHolder::Here)
                        .map(|(h, _)| h.clone())
                        .collect()
                })
                .unwrap_or_default();
            let found = core.found.get(&target.raw_id).cloned().ok_or("not_found")?;
            let down_id = if found.kind == DeviceKind::Emulator {
                core.booted.get(&target.raw_id).cloned()
            } else {
                Some(target.raw_id.clone())
            };
            if down_id
                .as_ref()
                .and_then(|down| core.leases.get(down))
                .is_some_and(|holder| holder != session_id)
            {
                return Err("session_busy");
            }
            core.controls.remove(&target.raw_id);
            let generation = core.bump_generation(&target.raw_id);
            let mut cancels = Vec::new();
            let mut idx = 0;
            while idx < core.agent_actions.len() {
                if core.agent_actions[idx].raw_id == target.raw_id
                    && core.agent_actions[idx].session_id == session_id
                {
                    cancels.push(core.agent_actions.swap_remove(idx).cancel_fn);
                } else {
                    idx += 1;
                }
            }
            self.wake.notify_all();
            let pump = if core
                .rows
                .get(&row_id)
                .and_then(|r| r.watch.as_ref())
                .is_some_and(|w| w.raw_id == target.raw_id)
            {
                core.detach_watch_for_row(row_id).0
            } else {
                None
            };
            let drv = core.live_streams.remove(&target.raw_id).map(|e| e.driver);
            (prev_here, found, pump, drv, cancels, down_id, generation)
        };

        for cancel in cancels {
            cancel();
        }
        if let Some(h) = pump_thread {
            let _ = h.join();
        }
        if let Some(mut drv) = driver_opt {
            drv.stop();
        }
        // Keep the running serial reserved until the host accepts shutdown.
        if found.state != DeviceState::Shutdown {
            self.backend.shutdown_device(&found)?;
        }
        {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id)
                || core.lease_generations.get(&target.raw_id) != Some(&generation)
            {
                return Err("conflict");
            }
            core.booted.remove(&target.raw_id);
            if down_id.as_deref() != Some(target.raw_id.as_str()) {
                core.leases.remove(&target.raw_id);
                if let Some(down) = down_id {
                    if core
                        .leases
                        .get(&down)
                        .is_some_and(|holder| holder != session_id)
                    {
                        core.save_leases();
                        return Err("session_busy");
                    }
                    core.bump_generation(&down);
                    core.leases.insert(down, session_id.to_owned());
                }
            }
            core.save_leases();
        }

        let (env, devices, revision) = self.fetch_snapshot(row_id, session_id, responses)?;
        let (target_device_id, recording) = {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            let row = core.rows.get(&row_id);
            let mut next_target = row.and_then(|r| {
                r.devices_by_handle
                    .contains_key(handle)
                    .then(|| handle.to_owned())
            });
            if next_target.is_none() && target.kind == DeviceKind::Emulator {
                next_target = devices
                    .iter()
                    .find(|d| {
                        d.holder == DeviceHolder::Here
                            && d.kind == DeviceKind::Emulator
                            && d.state == DeviceState::Shutdown
                            && !prev_here_handles.contains(&d.id)
                    })
                    .map(|d| d.id.clone());
            }
            let rec = row
                .and_then(|r| r.watch.as_ref())
                .map(ActiveWatch::project_recording)
                .unwrap_or(Value::Null);
            (next_target, rec)
        };
        self.broadcast_other_rows(row_id, responses);
        let mut resp = json!({
            "action": "shutdown",
            "session": session_id,
            "revision": revision,
            "environment": env.to_json(),
            "devices": devices.iter().map(WireDeviceItem::to_json).collect::<Vec<_>>(),
            "recording": recording,
        });
        if let Some(id) = target_device_id {
            resp["targetDeviceId"] = Value::String(id);
        }
        Ok(resp)
    }

    fn run_take_over(
        &self,
        row_id: usize,
        session_id: &str,
        target: &DeviceSnapshot,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        if target.holder != DeviceHolder::Here {
            return Err("operation_restricted");
        }
        if target.control != DeviceControlKind::Agent {
            return Err("conflict");
        }
        let mut cancels = Vec::new();
        {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id) {
                return Err("operation_restricted");
            }
            match core.controls.get(&target.raw_id).cloned() {
                Some(ControlEntry::Agent {
                    session_id: sid,
                    agent_name,
                }) if sid.as_str() == session_id => {
                    core.controls.insert(
                        target.raw_id.clone(),
                        ControlEntry::You {
                            session_id: sid,
                            agent_name,
                        },
                    );
                    for slot in &core.agent_actions {
                        if slot.raw_id == target.raw_id
                            && slot.session_id == session_id
                            && slot.in_flight
                        {
                            slot.interrupted_by_user.store(true, Ordering::Release);
                            cancels.push(slot.cancel_fn.clone());
                        }
                    }
                    self.wake.notify_all();
                }
                _ => return Err("conflict"),
            }
        }
        for cancel in cancels {
            cancel();
        }
        let (env, devices, revision) = self.fetch_snapshot(row_id, session_id, responses)?;
        let env_json = env.to_json();
        let devices_json: Vec<Value> = devices.iter().map(WireDeviceItem::to_json).collect();
        Self::emit_row(
            responses,
            row_id,
            json!({
                "event": "changed",
                "session": session_id,
                "revision": revision,
                "environment": env_json,
                "devices": devices_json,
            }),
        );
        self.broadcast_other_rows(row_id, responses);
        Ok(json!({
            "action": "takeOver",
            "session": session_id,
            "revision": revision,
            "environment": env_json,
            "devices": devices_json,
        }))
    }

    fn run_hand_back(
        &self,
        row_id: usize,
        session_id: &str,
        target: &DeviceSnapshot,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        if target.holder != DeviceHolder::Here {
            return Err("operation_restricted");
        }
        if target.control != DeviceControlKind::You {
            return Err("conflict");
        }
        {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id) {
                return Err("operation_restricted");
            }
            match core.controls.get(&target.raw_id).cloned() {
                Some(ControlEntry::You {
                    session_id: sid,
                    agent_name,
                }) if sid.as_str() == session_id => {
                    core.controls.insert(
                        target.raw_id.clone(),
                        ControlEntry::Agent {
                            session_id: sid,
                            agent_name,
                        },
                    );
                    self.wake.notify_all();
                }
                _ => return Err("conflict"),
            }
        }
        let (env, devices, revision) = self.fetch_snapshot(row_id, session_id, responses)?;
        let env_json = env.to_json();
        let devices_json: Vec<Value> = devices.iter().map(WireDeviceItem::to_json).collect();
        Self::emit_row(
            responses,
            row_id,
            json!({
                "event": "changed",
                "session": session_id,
                "revision": revision,
                "environment": env_json,
                "devices": devices_json,
            }),
        );
        self.broadcast_other_rows(row_id, responses);
        Ok(json!({
            "action": "handBack",
            "session": session_id,
            "revision": revision,
            "environment": env_json,
            "devices": devices_json,
        }))
    }

    fn run_appearance(
        &self,
        row_id: usize,
        session_id: &str,
        handle: &str,
        target: &DeviceSnapshot,
    ) -> ResultOf<Value> {
        if target.holder != DeviceHolder::Here {
            return Err("operation_restricted");
        }
        if !is_running_device(target.state, &target.problems) {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            let mut resp = core.cached_snapshot_response("appearance", row_id, session_id);
            resp["targetDeviceId"] = Value::String(handle.to_owned());
            resp["appearance"] = Value::Null;
            return Ok(resp);
        }
        let found = {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id) {
                return Err("operation_restricted");
            }
            core.found.get(&target.raw_id).cloned().ok_or("not_found")?
        };
        let appearance = self.backend.appearance(&found)?;
        let core = self.inner.lock().map_err(|_| "request_failed")?;
        let mut resp = core.cached_snapshot_response("appearance", row_id, session_id);
        resp["targetDeviceId"] = Value::String(handle.to_owned());
        resp["appearance"] = appearance
            .map(|a| Value::String(a.as_str().to_owned()))
            .unwrap_or(Value::Null);
        Ok(resp)
    }

    fn run_set_appearance(
        &self,
        row_id: usize,
        session_id: &str,
        handle: &str,
        target: &DeviceSnapshot,
        appearance: DeviceAppearance,
    ) -> ResultOf<Value> {
        if target.holder != DeviceHolder::Here {
            return Err("operation_restricted");
        }
        if !is_running_device(target.state, &target.problems) {
            return Err("conflict");
        }
        let found = {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id) {
                return Err("operation_restricted");
            }
            core.found.get(&target.raw_id).cloned().ok_or("not_found")?
        };
        self.backend.set_appearance(&found, appearance)?;
        let core = self.inner.lock().map_err(|_| "request_failed")?;
        if let Some(watch) = core.rows.get(&row_id).and_then(|r| r.watch.as_ref())
            && watch.raw_id == target.raw_id
        {
            watch.pump_signal.notify();
        }
        let mut resp = core.cached_snapshot_response("setAppearance", row_id, session_id);
        resp["targetDeviceId"] = Value::String(handle.to_owned());
        resp["appearance"] = Value::String(appearance.as_str().to_owned());
        Ok(resp)
    }

    fn ensure_live_stream(&self, found: &FoundDevice) -> ResultOf<(Option<DeviceScreen>, bool)> {
        {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            if let Some(existing) = core.live_streams.get(&found.id) {
                return Ok((existing.screen.clone(), existing.input));
            }
        }
        let inner_weak = Arc::downgrade(&self.inner);
        let raw_id = found.id.clone();
        let sink: EventSink = Arc::new(move |event| {
            let Some(inner) = inner_weak.upgrade() else {
                return;
            };
            Self::handle_stream_event(&inner, &raw_id, event);
        });
        let (driver, screen, input) = self.backend.start_stream(found, sink)?;
        let mut duplicate_driver = None;
        let out = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            if let Some(existing) = core.live_streams.get(&found.id) {
                duplicate_driver = Some(driver);
                (existing.screen.clone(), existing.input)
            } else {
                core.live_streams.insert(
                    found.id.clone(),
                    LiveStreamEntry {
                        driver,
                        screen: screen.clone(),
                        input,
                    },
                );
                (screen, input)
            }
        };
        if let Some(mut dup) = duplicate_driver {
            dup.stop();
        }
        Ok(out)
    }

    fn handle_stream_event(inner: &Arc<Mutex<ManagerCore>>, raw_id: &str, event: StreamEvent) {
        let mut outgoing: Vec<(usize, Value)> = Vec::new();
        let tx = {
            let Ok(mut core) = inner.lock() else {
                return;
            };
            if core.closed {
                return;
            }
            let tx = core.responses.clone();
            match event {
                StreamEvent::InputAvailable(avail) => {
                    let changed = core.live_streams.get_mut(raw_id).is_some_and(|live| {
                        if live.input != avail {
                            live.input = avail;
                            true
                        } else {
                            false
                        }
                    });
                    if !changed {
                        return;
                    }
                    // Notify watched rows with updated `input` capability.
                    let env = core.cached_environment.clone().unwrap_or_default();
                    let row_sessions: Vec<(usize, String)> = core
                        .rows
                        .iter()
                        .filter(|(_, r)| r.handle_by_raw_id.contains_key(raw_id))
                        .map(|(&rid, r)| (rid, r.session_id.clone()))
                        .collect();
                    for (rid, sid) in row_sessions {
                        if let Ok((e, devs, rev)) =
                            core.project_row_snapshot(rid, &sid, env.clone())
                        {
                            outgoing.push((
                                rid,
                                json!({
                                    "event": "changed",
                                    "session": sid,
                                    "revision": rev,
                                    "environment": e.to_json(),
                                    "devices": devs.iter().map(WireDeviceItem::to_json).collect::<Vec<_>>(),
                                }),
                            ));
                        }
                    }
                }
                StreamEvent::Screen(screen) => {
                    if let Some(live) = core.live_streams.get_mut(raw_id) {
                        live.screen = Some(screen.clone());
                    }
                    for (&rid, row) in &mut core.rows {
                        if let Some(watch) = row.watch.as_mut()
                            && watch.raw_id == raw_id
                        {
                            watch.screen = Some(screen.clone());
                            if watch.state == DeviceStreamState::Starting {
                                watch.state = DeviceStreamState::Live;
                            }
                            watch.pump_signal.notify();
                            outgoing.push((
                                rid,
                                json!({
                                    "event": "screen",
                                    "session": watch.session_id,
                                    "deviceId": watch.handle,
                                    "screen": screen.to_json(),
                                }),
                            ));
                        }
                    }
                }
                StreamEvent::Ended(err_msg) => {
                    let sanitized = err_msg
                        .as_deref()
                        .map(|e| sanitize_single_line(e, 200))
                        .filter(|e| !e.is_empty());
                    let next_state = if sanitized.is_some() {
                        DeviceStreamState::Error
                    } else {
                        DeviceStreamState::Stopped
                    };
                    for (&rid, row) in &mut core.rows {
                        if let Some(watch) = row.watch.as_mut()
                            && watch.raw_id == raw_id
                        {
                            watch.state = next_state;
                            watch.error = sanitized.clone();
                            watch.pump_stop.store(true, Ordering::Release);
                            watch.pump_signal.notify();
                            if watch.recording.take().is_some() {
                                outgoing.push((
                                    rid,
                                    json!({
                                        "event": "recording",
                                        "session": watch.session_id,
                                        "recording": Value::Null,
                                    }),
                                ));
                            }
                            let mut payload = watch.project_stream();
                            payload["event"] = Value::String("stream".to_owned());
                            payload["session"] = Value::String(watch.session_id.clone());
                            outgoing.push((rid, payload));
                        }
                    }
                }
                StreamEvent::Frame { kind, data } => {
                    if data.is_empty() {
                        return;
                    }
                    let now = now_ms();
                    for (&rid, row) in &mut core.rows {
                        let Some(watch) = row.watch.as_mut() else {
                            continue;
                        };
                        if watch.raw_id != raw_id {
                            continue;
                        }
                        match kind {
                            StreamFrameKind::Seed => {
                                if let Ok((w, h, b64)) = validate_image_bytes("image/jpeg", &data) {
                                    watch.preview_seq = watch.preview_seq.saturating_add(1);
                                    watch.preview_last_sent_at = now;
                                    outgoing.push((
                                        rid,
                                        json!({
                                            "event": "frame",
                                            "session": watch.session_id,
                                            "deviceId": watch.handle,
                                            "seq": watch.preview_seq,
                                            "format": "jpeg",
                                            "width": w,
                                            "height": h,
                                            "data": b64,
                                        }),
                                    ));
                                }
                            }
                            StreamFrameKind::Description => {
                                let codec = watch
                                    .screen
                                    .as_ref()
                                    .map(|s| s.codec.clone())
                                    .unwrap_or_else(|| infer_avc_codec(&data));
                                watch.description = Some((codec, data.clone()));
                            }
                            StreamFrameKind::Key | StreamFrameKind::Delta => {
                                let is_key = kind == StreamFrameKind::Key;
                                let was_recordable = watch.can_record();
                                watch.has_video_frames = true;
                                watch.state = DeviceStreamState::Live;
                                watch.error = None;
                                if is_key {
                                    watch.last_keyframe = Some((data.clone(), now));
                                }
                                if let Some(rec) = watch.recording.as_mut()
                                    && (!rec.awaiting_key || is_key)
                                {
                                    rec.awaiting_key = false;
                                    if rec.samples.len() < MAX_RECORDING_SAMPLES
                                        && rec.total_bytes.saturating_add(data.len())
                                            <= MAX_RECORDING_BYTES
                                    {
                                        rec.total_bytes =
                                            rec.total_bytes.saturating_add(data.len());
                                        rec.samples.push(RecordedVideoSample {
                                            data: data.clone(),
                                            key: is_key,
                                            at_ms: now,
                                        });
                                    }
                                }
                                if !was_recordable && watch.can_record() {
                                    let mut payload = watch.project_stream();
                                    payload["event"] = Value::String("stream".to_owned());
                                    payload["session"] = Value::String(watch.session_id.clone());
                                    outgoing.push((rid, payload));
                                }
                            }
                        }
                    }
                }
            }
            tx
        };
        if let Some(tx) = tx {
            for (rid, payload) in outgoing {
                Self::emit_row(&tx, rid, payload);
            }
        }
    }

    fn run_watch(
        &self,
        row_id: usize,
        session_id: &str,
        handle: &str,
        target: &DeviceSnapshot,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        if target.holder != DeviceHolder::Here {
            return Err("operation_restricted");
        }
        if !is_running_device(target.state, &target.problems) {
            return Err("conflict");
        }
        let (found, old_pump) = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id) {
                return Err("operation_restricted");
            }
            let found = core.found.get(&target.raw_id).cloned().ok_or("not_found")?;
            let old_pump = if core
                .rows
                .get(&row_id)
                .and_then(|r| r.watch.as_ref())
                .is_some_and(|w| w.raw_id != target.raw_id)
            {
                core.detach_watch_for_row(row_id).0
            } else {
                None
            };
            (found, old_pump)
        };
        if let Some(h) = old_pump {
            let _ = h.join();
        }

        let (screen, _input) = self.ensure_live_stream(&found)?;

        let mut prev_pump_to_join = None;
        let (resp, changed_push) = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id) {
                return Err("operation_restricted");
            }
            core.responses = Some(responses.clone());

            // Refresh existing row item `input` flag so client sees updated interactivity immediately.
            let live_input = core
                .live_streams
                .get(&target.raw_id)
                .is_some_and(|l| l.input);
            let mut input_changed = false;
            if let Some(row) = core.rows.get_mut(&row_id) {
                if let Some(snap) = row.devices_by_handle.get_mut(handle) {
                    if snap.input != live_input {
                        snap.input = live_input;
                        input_changed = true;
                    }
                }
                if let Some(item) = row.items.iter_mut().find(|i| i.id == handle) {
                    item.input = live_input;
                }
                if let Some(old_watch) = row.watch.take() {
                    old_watch.pump_stop.store(true, Ordering::Release);
                    old_watch.pump_signal.notify();
                    prev_pump_to_join = old_watch.pump_thread;
                }
            }

            let pump_stop = Arc::new(AtomicBool::new(false));
            let pump_signal = Arc::new(PumpSignal::new());
            let interval_ms = core.config.frame_interval_ms;
            let pump_thread = self.spawn_preview_pump(
                row_id,
                session_id.to_owned(),
                handle.to_owned(),
                found.clone(),
                pump_stop.clone(),
                pump_signal.clone(),
                interval_ms,
                responses.clone(),
            );

            let watch = ActiveWatch {
                handle: handle.to_owned(),
                raw_id: target.raw_id.clone(),
                session_id: session_id.to_owned(),
                state: if screen.is_some() {
                    DeviceStreamState::Live
                } else {
                    DeviceStreamState::Starting
                },
                error: None,
                screen,
                description: None,
                last_keyframe: None,
                has_video_frames: false,
                preview_seq: 0,
                preview_acked_seq: 0,
                preview_last_sent_at: 0,
                recording: None,
                pump_stop,
                pump_signal,
                pump_thread,
            };
            let stream_json = watch.project_stream();
            let rec_json = watch.project_recording();
            if let Some(row) = core.rows.get_mut(&row_id) {
                row.watch = Some(watch);
            }
            if let Some(live) = core.live_streams.get(&target.raw_id) {
                live.driver.request_keyframe();
            }
            let mut resp = core.cached_snapshot_response("watch", row_id, session_id);
            resp["targetDeviceId"] = Value::String(handle.to_owned());
            resp["stream"] = stream_json;
            resp["recording"] = rec_json;
            let changed_push = input_changed.then(|| {
                json!({
                    "event": "changed",
                    "session": session_id,
                    "revision": resp["revision"],
                    "environment": resp["environment"],
                    "devices": resp["devices"],
                })
            });
            (resp, changed_push)
        };
        if let Some(h) = prev_pump_to_join {
            let _ = h.join();
        }
        if let Some(push) = changed_push {
            Self::emit_row(responses, row_id, push);
        }
        Ok(resp)
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_preview_pump(
        &self,
        row_id: usize,
        session_id: String,
        handle: String,
        found: FoundDevice,
        stop: Arc<AtomicBool>,
        signal: Arc<PumpSignal>,
        interval_ms: u64,
        tx: Sender<Event>,
    ) -> Option<thread::JoinHandle<()>> {
        let inner = self.inner.clone();
        let backend = self.backend.clone();
        let raw_id = found.id.clone();
        thread::Builder::new()
            .name("desktop-device-pump".into())
            .spawn(move || {
                let mut first = true;
                while !stop.load(Ordering::Acquire) && !tx.is_closed() {
                    if !first {
                        signal.wait_timeout(Duration::from_millis(interval_ms));
                    }
                    first = false;
                    if stop.load(Ordering::Acquire) || tx.is_closed() {
                        break;
                    }
                    // Check backpressure & lease ownership before capturing.
                    let can_capture = {
                        let Ok(core) = inner.lock() else {
                            break;
                        };
                        if core.closed {
                            break;
                        }
                        if core.leases.get(&raw_id).map(String::as_str) != Some(session_id.as_str())
                        {
                            break;
                        }
                        let Some(watch) = core.rows.get(&row_id).and_then(|r| r.watch.as_ref())
                        else {
                            break;
                        };
                        if watch.raw_id != raw_id
                            || matches!(
                                watch.state,
                                DeviceStreamState::Stopped | DeviceStreamState::Error
                            )
                        {
                            break;
                        }
                        let now = now_ms();
                        !(watch.preview_seq > watch.preview_acked_seq
                            && now.saturating_sub(watch.preview_last_sent_at)
                                < PREVIEW_ACK_STALE_MS)
                    };
                    if !can_capture {
                        continue;
                    }
                    let shot = match backend.screenshot(&found) {
                        Ok(bytes) => bytes,
                        Err(code) if matches!(code, "operation_restricted" | "not_found") => {
                            let payload = {
                                let Ok(mut core) = inner.lock() else {
                                    break;
                                };
                                if let Some(watch) =
                                    core.rows.get_mut(&row_id).and_then(|r| r.watch.as_mut())
                                    && watch.raw_id == raw_id
                                {
                                    watch.state = DeviceStreamState::Error;
                                    watch.error = Some(code.to_owned());
                                    watch.recording = None;
                                    let mut p = watch.project_stream();
                                    p["event"] = Value::String("stream".to_owned());
                                    p["session"] = Value::String(session_id.clone());
                                    Some(p)
                                } else {
                                    None
                                }
                            };
                            if let Some(p) = payload {
                                Self::emit_row(&tx, row_id, p);
                            }
                            break;
                        }
                        Err(_) => continue,
                    };
                    let Ok((width, height, b64)) = validate_image_bytes("image/png", &shot) else {
                        continue;
                    };
                    let seq = {
                        let Ok(mut core) = inner.lock() else {
                            break;
                        };
                        if core.closed || stop.load(Ordering::Acquire) {
                            break;
                        }
                        let Some(watch) = core.rows.get_mut(&row_id).and_then(|r| r.watch.as_mut())
                        else {
                            break;
                        };
                        if watch.raw_id != raw_id || watch.handle != handle {
                            break;
                        }
                        watch.preview_seq = watch.preview_seq.saturating_add(1);
                        watch.preview_last_sent_at = now_ms();
                        watch.preview_seq
                    };
                    Self::emit_row(
                        &tx,
                        row_id,
                        json!({
                            "event": "frame",
                            "session": session_id,
                            "deviceId": handle,
                            "seq": seq,
                            "format": "png",
                            "width": width,
                            "height": height,
                            "data": b64,
                        }),
                    );
                }
            })
            .ok()
    }

    fn run_capture(
        &self,
        row_id: usize,
        session_id: &str,
        handle: &str,
        target: &DeviceSnapshot,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        if target.holder != DeviceHolder::Here {
            return Err("operation_restricted");
        }
        if !is_running_device(target.state, &target.problems) {
            return Err("conflict");
        }
        let found = {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id) {
                return Err("operation_restricted");
            }
            core.found.get(&target.raw_id).cloned().ok_or("not_found")?
        };
        let _ = self.ensure_live_stream(&found);
        let bytes = self.backend.screenshot(&found)?;
        let (width, height, png_b64) = validate_image_bytes("image/png", &bytes)?;

        let (env, devices, revision) = self.fetch_snapshot(row_id, session_id, responses)?;
        {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            let current = core
                .rows
                .get(&row_id)
                .and_then(|r| r.devices_by_handle.get(handle))
                .ok_or("not_found")?;
            if current.raw_id != target.raw_id {
                return Err("not_found");
            }
            if current.holder != DeviceHolder::Here {
                return Err("operation_restricted");
            }
            if !is_running_device(current.state, &current.problems) {
                return Err("conflict");
            }
        }
        Ok(json!({
            "action": "capture",
            "session": session_id,
            "revision": revision,
            "environment": env.to_json(),
            "devices": devices.iter().map(WireDeviceItem::to_json).collect::<Vec<_>>(),
            "frame": {
                "deviceId": handle,
                "width": width,
                "height": height,
                "png": png_b64,
            },
        }))
    }

    fn run_save_screenshot(
        &self,
        row_id: usize,
        session_id: &str,
        handle: &str,
        target: &DeviceSnapshot,
    ) -> ResultOf<Value> {
        if target.holder != DeviceHolder::Here {
            return Err("operation_restricted");
        }
        if !is_running_device(target.state, &target.problems) {
            return Err("conflict");
        }
        let (found, downloads_dir) = {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id) {
                return Err("operation_restricted");
            }
            let found = core.found.get(&target.raw_id).cloned().ok_or("not_found")?;
            (found, core.config.downloads_dir.clone())
        };
        let bytes = self.backend.screenshot(&found)?;
        let _ = validate_image_bytes("image/png", &bytes)?;
        let saved = write_unique_capture(&downloads_dir, &target.name, "png", &bytes, now_ms())?;
        let core = self.inner.lock().map_err(|_| "request_failed")?;
        let mut resp = core.cached_snapshot_response("saveScreenshot", row_id, session_id);
        resp["targetDeviceId"] = Value::String(handle.to_owned());
        resp["savedCapture"] = saved.to_json();
        Ok(resp)
    }

    fn run_start_recording(
        &self,
        row_id: usize,
        session_id: &str,
        handle: &str,
        target: &DeviceSnapshot,
    ) -> ResultOf<Value> {
        if target.holder != DeviceHolder::Here {
            return Err("operation_restricted");
        }
        if !is_running_device(target.state, &target.problems) {
            return Err("conflict");
        }
        let mut core = self.inner.lock().map_err(|_| "request_failed")?;
        if core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id) {
            return Err("operation_restricted");
        }
        let now = now_ms();
        let (stream_json, rec_json) = {
            let watch = core
                .rows
                .get_mut(&row_id)
                .and_then(|r| r.watch.as_mut())
                .ok_or("conflict")?;
            if watch.handle != handle || watch.raw_id != target.raw_id {
                return Err("conflict");
            }
            if watch.recording.is_some() {
                return Err("session_busy");
            }
            if !watch.can_record() {
                return Err("conflict");
            }
            let (codec, description) = watch.description.clone().ok_or("conflict")?;
            let (width, height) = watch
                .screen
                .as_ref()
                .map(|s| (s.width, s.height))
                .unwrap_or((1080, 1920));
            let mut samples = Vec::new();
            let mut total_bytes = 0usize;
            let mut awaiting_key = true;
            if let Some((kf, _)) = &watch.last_keyframe {
                total_bytes = kf.len();
                samples.push(RecordedVideoSample {
                    data: kf.clone(),
                    key: true,
                    at_ms: now,
                });
                awaiting_key = false;
            }
            watch.recording = Some(ActiveRecording {
                since: now,
                device_name: target.name.clone(),
                codec,
                description,
                width,
                height,
                samples,
                total_bytes,
                awaiting_key,
            });
            (watch.project_stream(), watch.project_recording())
        };
        let mut resp = core.cached_snapshot_response("startRecording", row_id, session_id);
        resp["targetDeviceId"] = Value::String(handle.to_owned());
        resp["stream"] = stream_json;
        resp["recording"] = rec_json;
        Ok(resp)
    }

    fn run_stop_recording(
        &self,
        row_id: usize,
        session_id: &str,
        handle: Option<&str>,
    ) -> ResultOf<Value> {
        let (rec, target_handle, stream_json, downloads_dir) = {
            let mut core = self.inner.lock().map_err(|_| "request_failed")?;
            let downloads_dir = core.config.downloads_dir.clone();
            let watch = core
                .rows
                .get_mut(&row_id)
                .and_then(|r| r.watch.as_mut())
                .ok_or("not_found")?;
            if watch.session_id != session_id || handle.is_some_and(|h| watch.handle != h) {
                return Err("not_found");
            }
            let rec = watch.recording.take().ok_or("not_found")?;
            (
                rec,
                watch.handle.clone(),
                watch.project_stream(),
                downloads_dir,
            )
        };
        if rec.samples.is_empty() {
            return Err("request_failed");
        }
        let mp4_bytes = mux_iso_bmff_mp4(
            &rec.codec,
            &rec.description,
            rec.width,
            rec.height,
            &rec.samples,
        )?;
        let saved = write_unique_capture(
            &downloads_dir,
            &rec.device_name,
            "mp4",
            &mp4_bytes,
            now_ms(),
        )?;
        let core = self.inner.lock().map_err(|_| "request_failed")?;
        let mut resp = core.cached_snapshot_response("stopRecording", row_id, session_id);
        resp["targetDeviceId"] = Value::String(target_handle);
        resp["stream"] = stream_json;
        resp["recording"] = Value::Null;
        resp["savedCapture"] = saved.to_json();
        Ok(resp)
    }

    fn run_input(
        &self,
        row_id: usize,
        session_id: &str,
        target: &DeviceSnapshot,
        input: WireDeviceInput,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        if target.holder != DeviceHolder::Here {
            return Err("operation_restricted");
        }
        if target.control == DeviceControlKind::Agent || !target.input {
            return Err("operation_restricted");
        }
        if !is_running_device(target.state, &target.problems) {
            return Err("conflict");
        }

        // Intermediate `touch: move` events skip redundant discovery polling so drags stay smooth.
        let skip_preflight = matches!(
            input,
            WireDeviceInput::Touch {
                phase: TouchPhase::Move,
                ..
            }
        );
        if !skip_preflight {
            let now = now_ms();
            let live_list = self.backend.list_devices(false, now)?;
            let live_dev = live_list
                .iter()
                .find(|d| d.id == target.raw_id)
                .ok_or("not_found")?;
            if !is_running_device(live_dev.state, &sanitize_problems(&live_dev.problems)) {
                return Err("conflict");
            }
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id) {
                return Err("operation_restricted");
            }
            if let Some(ctrl) = core.controls.get(&target.raw_id)
                && ctrl.session_id() == session_id
                && ctrl.kind() == DeviceControlKind::Agent
            {
                return Err("operation_restricted");
            }
        }

        let is_non_end_touch = matches!(
            input,
            WireDeviceInput::Touch {
                phase: TouchPhase::Begin | TouchPhase::Move,
                ..
            }
        );

        let fallback_found = {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            if core.leases.get(&target.raw_id).map(String::as_str) != Some(session_id) {
                return Err("operation_restricted");
            }
            if let Some(ctrl) = core.controls.get(&target.raw_id)
                && ctrl.session_id() == session_id
                && ctrl.kind() == DeviceControlKind::Agent
            {
                return Err("operation_restricted");
            }
            if let Some(live) = core.live_streams.get(&target.raw_id) {
                if !live.input {
                    return Err("operation_restricted");
                }
                match &input {
                    WireDeviceInput::Tap { x, y } => {
                        live.driver.send_input(WireDeviceInput::Touch {
                            phase: TouchPhase::Begin,
                            x: *x,
                            y: *y,
                            finger: None,
                        })?;
                        live.driver.send_input(WireDeviceInput::Touch {
                            phase: TouchPhase::End,
                            x: *x,
                            y: *y,
                            finger: None,
                        })?;
                    }
                    other => live.driver.send_input(other.clone())?,
                }
                None
            } else {
                Some(core.found.get(&target.raw_id).cloned().ok_or("not_found")?)
            }
        };

        if let Some(found) = fallback_found {
            self.backend.send_direct_input(&found, &input)?;
        }

        if is_non_end_touch {
            let core = self.inner.lock().map_err(|_| "request_failed")?;
            return Ok(core.cached_snapshot_response("input", row_id, session_id));
        }

        let (env, devices, revision) = self.fetch_snapshot(row_id, session_id, responses)?;
        if let Ok(core) = self.inner.lock()
            && let Some(watch) = core.rows.get(&row_id).and_then(|r| r.watch.as_ref())
            && watch.raw_id == target.raw_id
        {
            watch.pump_signal.notify();
        }
        Ok(json!({
            "action": "input",
            "session": session_id,
            "revision": revision,
            "environment": env.to_json(),
            "devices": devices.iter().map(WireDeviceItem::to_json).collect::<Vec<_>>(),
        }))
    }

    fn ensure_poller_locked(&self, core: &mut ManagerCore) {
        if core.poll_thread.is_some() || core.closed {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let signal = Arc::new(PumpSignal::new());
        let interval_ms = core.config.list_poll_interval_ms;
        let inner = self.inner.clone();
        let backend = self.backend.clone();
        let stop_bg = stop.clone();
        let signal_bg = signal.clone();

        if let Ok(handle) = thread::Builder::new()
            .name("desktop-devices-poll".into())
            .spawn(move || {
                while !stop_bg.load(Ordering::Acquire) {
                    signal_bg.wait_timeout(Duration::from_millis(interval_ms));
                    if stop_bg.load(Ordering::Acquire) {
                        break;
                    }
                    let (still_watching, tx) = {
                        let Ok(core) = inner.lock() else {
                            break;
                        };
                        (
                            !core.closed && !core.list_watchers.is_empty(),
                            core.responses.clone(),
                        )
                    };
                    if !still_watching {
                        break;
                    }
                    let Some(tx) = tx else {
                        break;
                    };
                    if tx.is_closed() {
                        break;
                    }
                    let now = now_ms();
                    let env = backend.environment();
                    let Ok(found_list) = backend.list_devices(true, now) else {
                        continue;
                    };
                    let mut outgoing = Vec::new();
                    {
                        let Ok(mut core) = inner.lock() else {
                            break;
                        };
                        if core.closed || core.list_watchers.is_empty() {
                            break;
                        }
                        core.apply_found_list(found_list, now);
                        let sig = core.compute_list_signature();
                        if sig != core.last_list_signature {
                            core.last_list_signature = sig;
                            let watched_rows: Vec<(usize, String)> = core
                                .list_watchers
                                .iter()
                                .filter_map(|&rid| {
                                    core.rows
                                        .get(&rid)
                                        .map(|r| (rid, r.session_id.clone()))
                                })
                                .collect();
                            for (rid, sid) in watched_rows {
                                if let Ok((e, devs, rev)) =
                                    core.project_row_snapshot(rid, &sid, env.clone())
                                {
                                    outgoing.push((
                                        rid,
                                        json!({
                                            "event": "changed",
                                            "session": sid,
                                            "revision": rev,
                                            "environment": e.to_json(),
                                            "devices": devs.iter().map(WireDeviceItem::to_json).collect::<Vec<_>>(),
                                        }),
                                    ));
                                }
                            }
                        }
                    }
                    for (rid, payload) in outgoing {
                        Self::emit_row(&tx, rid, payload);
                    }
                }
            })
        {
            core.poll_stop = Some(stop);
            core.poll_signal = Some(signal);
            core.poll_thread = Some(handle);
        }
    }

    fn take_poller_locked(core: &mut ManagerCore) -> Option<thread::JoinHandle<()>> {
        if let Some(stop) = core.poll_stop.take() {
            stop.store(true, Ordering::Release);
        }
        if let Some(signal) = core.poll_signal.take() {
            signal.notify();
        }
        core.poll_thread.take()
    }

    /// Stops all background threads, preview pumps, live streams, and cleans up resources.
    pub(super) fn shutdown(&self) {
        let mut threads = Vec::new();
        let mut drivers = Vec::new();
        let mut cancels = Vec::new();
        if let Ok(mut core) = self.inner.lock() {
            core.closed = true;
            for slot in core.agent_actions.drain(..) {
                cancels.push(slot.cancel_fn);
            }
            self.wake.notify_all();
            if let Some(poller) = Self::take_poller_locked(&mut core) {
                threads.push(poller);
            }
            let row_ids: Vec<usize> = core.rows.keys().copied().collect();
            for rid in row_ids {
                let (pump, _, _) = core.detach_watch_for_row(rid);
                if let Some(h) = pump {
                    threads.push(h);
                }
            }
            core.rows.clear();
            core.list_watchers.clear();
            for (_, entry) in core.live_streams.drain() {
                drivers.push(entry.driver);
            }
        }
        for cancel in cancels {
            cancel();
        }
        for handle in threads {
            let _ = handle.join();
        }
        for mut drv in drivers {
            drv.stop();
        }
    }

    #[cfg(test)]
    pub(super) fn set_control_wait_ms(&self, ms: u64) {
        if let Ok(mut core) = self.inner.lock() {
            core.control_wait_ms = ms;
        }
    }

    #[cfg(test)]
    pub(super) fn owner_with_flag(
        &self,
        session_id: &str,
        agent_name: &str,
        raw_id: &str,
        flag: Arc<AtomicBool>,
        responses: &Sender<Event>,
    ) -> ResultOf<AgentControl> {
        let set = flag.clone();
        self.owner_with(
            session_id,
            agent_name,
            raw_id,
            Arc::new(move || set.store(true, Ordering::Release)),
            Arc::new(move || flag.load(Ordering::Acquire)),
            responses,
        )
    }

    pub(super) fn lease_write_result(&self) -> ResultOf<()> {
        self.inner
            .lock()
            .map_err(|_| "request_failed")?
            .lease_write_error
            .map_or(Ok(()), Err)
    }

    pub(super) fn lease_holder(&self, raw_id: &str) -> Option<String> {
        self.inner
            .lock()
            .ok()
            .and_then(|core| core.leases.get(raw_id).cloned())
    }

    #[cfg(test)]
    pub(super) fn control_kind(&self, raw_id: &str) -> DeviceControlKind {
        self.inner
            .lock()
            .ok()
            .and_then(|core| core.controls.get(raw_id).map(ControlEntry::kind))
            .unwrap_or(DeviceControlKind::Idle)
    }

    #[cfg(test)]
    pub(super) fn inject_stream_event(&self, raw_id: &str, event: StreamEvent) {
        Self::handle_stream_event(&self.inner, raw_id, event);
    }

    #[cfg(test)]
    pub(super) fn set_agent_control(
        &self,
        raw_id: &str,
        session_id: &str,
        agent_name: Option<&str>,
    ) {
        if let Ok(mut core) = self.inner.lock() {
            core.controls.insert(
                raw_id.to_owned(),
                ControlEntry::Agent {
                    session_id: session_id.to_owned(),
                    agent_name: agent_name.map(str::to_owned),
                },
            );
        }
    }

    #[cfg(test)]
    pub(super) fn emit_agent_act(&self, raw_id: &str, at: Option<(f64, f64)>) {
        let (tx, events) = {
            let Ok(core) = self.inner.lock() else {
                return;
            };
            let events: Vec<(usize, Value)> = core
                .rows
                .iter()
                .filter_map(|(&rid, row)| {
                    let watch = row.watch.as_ref()?;
                    if watch.raw_id != raw_id {
                        return None;
                    }
                    let at_val = at
                        .map(|(x, y)| json!({ "x": x, "y": y }))
                        .unwrap_or(Value::Null);
                    Some((
                        rid,
                        json!({
                            "event": "act",
                            "session": watch.session_id,
                            "deviceId": watch.handle,
                            "at": at_val,
                        }),
                    ))
                })
                .collect();
            (core.responses.clone(), events)
        };
        if let Some(tx) = tx {
            for (rid, payload) in events {
                Self::emit_row(&tx, rid, payload);
            }
        }
    }
}

impl Drop for DeviceManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}
