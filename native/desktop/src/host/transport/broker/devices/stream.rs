//! Live device streaming drivers:
//! - Android scrcpy v5.1 (H.264 video + binary control socket over ADB loopback forward)
//! - Android ADB direct fallback when `scrcpy-server` is not installed
//! - Physical iOS helper (`kettu-ios-device` on iOS 27+ / `kettu-ios-usb-capture` pre-iOS 27)
//! - macOS iOS Simulator preview driver (`xcrun simctl`)

use super::discovery::{
    FoundDevice, Tools, adb_direct_input, adb_direct_swipe, build_command, helper_path,
    is_safe_serial, is_safe_udid, query_android_screen, run_command_bytes,
};
use super::protocol::{
    DeviceKind, DeviceOrientation, DevicePlatform, DeviceScreen, KeyPhase, TouchPhase,
    WireDeviceButton, WireDeviceInput,
};
use super::scrcpy::{
    AnnexBToAvcc, FRAME_TAG_BUTTON, FRAME_TAG_DELTA, FRAME_TAG_DESCRIPTION, FRAME_TAG_KEY,
    FRAME_TAG_KEYFRAME, FRAME_TAG_REQUEST_KEYFRAME, FRAME_TAG_SCREEN, FRAME_TAG_SEED,
    FRAME_TAG_STATUS, FRAME_TAG_TOUCH, FrameReader, SCRCPY_CODEC_H264, SCRCPY_MAX_TEXT_BYTES,
    SCRCPY_VERSION, ScrcpyVideoEvent, ScrcpyVideoReader, ascii_key, back_message,
    clipboard_message, encode_json_frame, hid_usage, keycode_for_button, keycode_for_web_code,
    keycode_message, reset_video_message, rotate_message, scroll_message, text_chunks,
    text_message, touch_message,
};
use super::*;
use std::io::ErrorKind;
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Stdio};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

const SCRCPY_DEVICE_PATH: &str = "/data/local/tmp/kettu-scrcpy-server.jar";
const SCRCPY_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const SCRCPY_RETRY_INTERVAL: Duration = Duration::from_millis(200);
const SOCKET_POLL_TIMEOUT: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StreamFrameKind {
    Description,
    Key,
    Delta,
    Seed,
}

#[derive(Clone, Debug)]
pub(super) enum StreamEvent {
    Screen(DeviceScreen),
    Frame {
        kind: StreamFrameKind,
        data: Vec<u8>,
    },
    InputAvailable(bool),
    Ended(Option<String>),
}

pub(super) enum DriverCommand {
    Input(WireDeviceInput),
    RequestKeyframe,
    Stop,
}

pub(super) type EventSink = Arc<dyn Fn(StreamEvent) + Send + Sync>;

pub(super) struct LiveDriver {
    stop_flag: Arc<AtomicBool>,
    commands: mpsc::Sender<DriverCommand>,
    threads: Vec<thread::JoinHandle<()>>,
}

impl LiveDriver {
    pub(super) fn start(
        tools: &Tools,
        found: &FoundDevice,
        sink: EventSink,
    ) -> ResultOf<(Self, Option<DeviceScreen>, bool)> {
        match (found.platform, found.kind) {
            (DevicePlatform::Android, DeviceKind::Emulator | DeviceKind::Physical) => {
                start_android_driver(tools, found, sink)
            }
            (DevicePlatform::Ios, DeviceKind::Emulator)
            | (DevicePlatform::Android, DeviceKind::Simulator) => Err("unsupported_op"),
            (DevicePlatform::Ios, DeviceKind::Physical) => {
                start_ios_physical_driver(tools, found, sink)
            }
            (DevicePlatform::Ios, DeviceKind::Simulator) => {
                start_ios_simulator_driver(tools, found, sink)
            }
        }
    }

    pub(super) fn send_input(&self, input: WireDeviceInput) -> ResultOf<()> {
        self.commands
            .send(DriverCommand::Input(input))
            .map_err(|_| "agent_unavailable")
    }

    pub(super) fn request_keyframe(&self) {
        let _ = self.commands.send(DriverCommand::RequestKeyframe);
    }

    pub(super) fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        let _ = self.commands.send(DriverCommand::Stop);
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }

    #[cfg(test)]
    pub(super) fn from_parts_for_test(
        stop_flag: Arc<AtomicBool>,
        commands: mpsc::Sender<DriverCommand>,
        threads: Vec<thread::JoinHandle<()>>,
    ) -> Self {
        Self {
            stop_flag,
            commands,
            threads,
        }
    }
}

impl Drop for LiveDriver {
    fn drop(&mut self) {
        self.stop();
    }
}

fn free_loopback_port() -> ResultOf<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|_| "request_failed")?;
    let port = listener.local_addr().map_err(|_| "request_failed")?.port();
    drop(listener);
    if port == 0 {
        return Err("request_failed");
    }
    Ok(port)
}

fn random_scid() -> ResultOf<String> {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).map_err(|_| "request_failed")?;
    let val = (u32::from_be_bytes(bytes) & 0x7fff_ffff).max(1);
    Ok(format!("{val:08x}"))
}

fn start_android_driver(
    tools: &Tools,
    found: &FoundDevice,
    sink: EventSink,
) -> ResultOf<(LiveDriver, Option<DeviceScreen>, bool)> {
    let adb = tools.adb.clone().ok_or("agent_unavailable")?;
    if !is_safe_serial(&found.target) {
        return Err("invalid_request");
    }
    if let Some(jar) = helper_path("scrcpy-server") {
        match start_android_scrcpy(adb.clone(), found.target.clone(), jar, sink.clone()) {
            Ok(driver) => return Ok(driver),
            Err(_) => {
                // Fall back to direct ADB control if scrcpy fails to push/bind.
            }
        }
    }
    start_android_adb_fallback(adb, found.target.clone(), sink)
}

fn start_android_adb_fallback(
    adb: PathBuf,
    serial: String,
    sink: EventSink,
) -> ResultOf<(LiveDriver, Option<DeviceScreen>, bool)> {
    let screen = query_android_screen(&adb, &serial).unwrap_or(DeviceScreen {
        width: 1080,
        height: 1920,
        orientation: DeviceOrientation::Portrait,
        codec: "avc1.42e01e".to_owned(),
    });
    let initial_dims = (screen.width, screen.height);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_bg = stop_flag.clone();
    let (tx, rx) = mpsc::channel::<DriverCommand>();
    let sink_bg = sink.clone();

    let worker = thread::Builder::new()
        .name("desktop-device-adb".into())
        .spawn(move || {
            let mut dims = initial_dims;
            let mut touch_start: Option<(f64, f64)> = None;
            let mut rotation_step: u8 = 0;
            while !stop_bg.load(Ordering::Acquire) {
                match rx.recv_timeout(SOCKET_POLL_TIMEOUT) {
                    Ok(DriverCommand::Stop) => break,
                    Ok(DriverCommand::RequestKeyframe) => {}
                    Ok(DriverCommand::Input(input)) => match input {
                        WireDeviceInput::Touch {
                            phase: TouchPhase::Begin,
                            x,
                            y,
                            ..
                        } => {
                            touch_start = Some((x, y));
                        }
                        WireDeviceInput::Touch {
                            phase: TouchPhase::Move,
                            ..
                        } => {}
                        WireDeviceInput::Touch {
                            phase: TouchPhase::End,
                            x,
                            y,
                            ..
                        } => {
                            let start = touch_start.take().unwrap_or((x, y));
                            let _ = adb_direct_swipe(&adb, &serial, dims, start, (x, y));
                        }
                        other => {
                            let is_rotate =
                                matches!(other, WireDeviceInput::Button(WireDeviceButton::Rotate));
                            let _ =
                                adb_direct_input(&adb, &serial, dims, &other, &mut rotation_step);
                            if is_rotate
                                && let Some(next_screen) = query_android_screen(&adb, &serial)
                            {
                                dims = (next_screen.width, next_screen.height);
                                sink_bg(StreamEvent::Screen(next_screen));
                            }
                        }
                    },
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .map_err(|_| "request_failed")?;

    sink(StreamEvent::Screen(screen.clone()));
    sink(StreamEvent::InputAvailable(true));
    Ok((
        LiveDriver {
            stop_flag,
            commands: tx,
            threads: vec![worker],
        },
        Some(screen),
        true,
    ))
}

struct ScrcpyCleanup {
    adb: PathBuf,
    serial: String,
    port: u16,
    child: Option<Child>,
}

impl Drop for ScrcpyCleanup {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if self.port != 0 {
            let spec = format!("tcp:{}", self.port);
            let _ = run_command_bytes(
                &self.adb,
                &["-s", &self.serial, "forward", "--remove", &spec],
                Duration::from_secs(5),
                4096,
            );
        }
    }
}

fn start_android_scrcpy(
    adb: PathBuf,
    serial: String,
    jar: PathBuf,
    sink: EventSink,
) -> ResultOf<(LiveDriver, Option<DeviceScreen>, bool)> {
    let jar_str = jar.to_str().ok_or("request_failed")?;
    let _ = run_command_bytes(
        &adb,
        &["-s", &serial, "push", jar_str, SCRCPY_DEVICE_PATH],
        Duration::from_secs(60),
        64 * 1024,
    )?;
    let scid = random_scid()?;
    let port = free_loopback_port()?;
    let tcp_spec = format!("tcp:{port}");
    let abstract_spec = format!("localabstract:scrcpy_{scid}");
    let _ = run_command_bytes(
        &adb,
        &["-s", &serial, "forward", &tcp_spec, &abstract_spec],
        Duration::from_secs(10),
        64 * 1024,
    )?;

    let mut cleanup = ScrcpyCleanup {
        adb: adb.clone(),
        serial: serial.clone(),
        port,
        child: None,
    };

    let classpath_arg = format!("CLASSPATH={SCRCPY_DEVICE_PATH}");
    let scid_arg = format!("scid={scid}");
    let mut cmd = build_command(&adb);
    cmd.args([
        "-s",
        &serial,
        "shell",
        &classpath_arg,
        "app_process",
        "/",
        "com.genymobile.scrcpy.Server",
        SCRCPY_VERSION,
        &scid_arg,
        "log_level=info",
        "tunnel_forward=true",
        "audio=false",
        "control=true",
        "video_codec=h264",
        "max_size=1920",
        "video_bit_rate=8000000",
        "max_fps=60",
        "cleanup=true",
        "clipboard_autosync=false",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    let child = cmd.spawn().map_err(|_| "agent_unavailable")?;
    cleanup.child = Some(child);

    // Connect video socket and wait for the dummy byte + initial stream bytes.
    let deadline = Instant::now() + SCRCPY_CONNECT_TIMEOUT;
    let mut reader = ScrcpyVideoReader::new();
    let mut converter = AnnexBToAvcc::default();
    let (video_stream, initial_events) = loop {
        if Instant::now() >= deadline {
            return Err("agent_unavailable");
        }
        if let Some(child) = cleanup.child.as_mut()
            && matches!(child.try_wait(), Ok(Some(_)))
        {
            return Err("agent_unavailable");
        }
        if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let mut probe = [0u8; 4096];
            match stream.read(&mut probe) {
                Ok(n) if n > 0 => {
                    if let Ok(ev) = reader.push(&probe[..n]) {
                        break (stream, ev);
                    }
                    return Err("request_failed");
                }
                _ => {}
            }
        }
        thread::sleep(SCRCPY_RETRY_INTERVAL);
    };

    let mut control_stream =
        TcpStream::connect(("127.0.0.1", port)).map_err(|_| "request_failed")?;
    let _ = control_stream.set_write_timeout(Some(Duration::from_secs(5)));
    let _ = video_stream.set_read_timeout(Some(SOCKET_POLL_TIMEOUT));

    let stop_flag = Arc::new(AtomicBool::new(false));
    let shared_size: Arc<Mutex<Option<(u32, u32)>>> = Arc::new(Mutex::new(None));
    let shared_codec: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    // Process any events already buffered during probe.
    let mut initial_screen = None;
    dispatch_scrcpy_events(
        &initial_events,
        &mut converter,
        &shared_size,
        &shared_codec,
        &sink,
        &mut initial_screen,
    );

    let (tx, rx) = mpsc::channel::<DriverCommand>();
    let stop_video = stop_flag.clone();
    let size_video = shared_size.clone();
    let codec_video = shared_codec.clone();
    let sink_video = sink.clone();

    let video_thread = thread::Builder::new()
        .name("desktop-scrcpy-video".into())
        .spawn(move || {
            let _guard = cleanup;
            let mut stream = video_stream;
            let mut buf = vec![0u8; 64 * 1024];
            let mut ignored_screen = None;
            while !stop_video.load(Ordering::Acquire) {
                match stream.read(&mut buf) {
                    Ok(0) => {
                        if !stop_video.load(Ordering::Acquire) {
                            sink_video(StreamEvent::Ended(Some("stream_closed".to_owned())));
                        }
                        break;
                    }
                    Ok(n) => match reader.push(&buf[..n]) {
                        Ok(events) => {
                            let failed = dispatch_scrcpy_events(
                                &events,
                                &mut converter,
                                &size_video,
                                &codec_video,
                                &sink_video,
                                &mut ignored_screen,
                            );
                            if failed {
                                break;
                            }
                        }
                        Err(_) => {
                            sink_video(StreamEvent::Ended(Some("protocol_error".to_owned())));
                            break;
                        }
                    },
                    Err(err)
                        if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                    Err(_) => {
                        if !stop_video.load(Ordering::Acquire) {
                            sink_video(StreamEvent::Ended(Some("stream_error".to_owned())));
                        }
                        break;
                    }
                }
            }
        })
        .map_err(|_| "request_failed")?;

    let stop_ctrl = stop_flag.clone();
    let size_ctrl = shared_size;
    let codec_ctrl = shared_codec;
    let ctrl_thread = match thread::Builder::new()
        .name("desktop-scrcpy-ctrl".into())
        .spawn(move || {
            let mut clipboard_seq: u64 = 1;
            while !stop_ctrl.load(Ordering::Acquire) {
                match rx.recv_timeout(SOCKET_POLL_TIMEOUT) {
                    Ok(DriverCommand::Stop) => break,
                    Ok(DriverCommand::RequestKeyframe) => {
                        if codec_ctrl.lock().ok().is_some_and(|c| c.is_some()) {
                            let _ = control_stream.write_all(&reset_video_message());
                        }
                    }
                    Ok(DriverCommand::Input(input)) => {
                        let size = size_ctrl.lock().ok().and_then(|s| *s);
                        write_scrcpy_input(&mut control_stream, size, &input, &mut clipboard_seq);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }) {
        Ok(handle) => handle,
        Err(_) => {
            stop_flag.store(true, Ordering::Release);
            let _ = video_thread.join();
            return Err("request_failed");
        }
    };

    sink(StreamEvent::InputAvailable(true));
    Ok((
        LiveDriver {
            stop_flag,
            commands: tx,
            threads: vec![ctrl_thread, video_thread],
        },
        initial_screen,
        true,
    ))
}

fn dispatch_scrcpy_events(
    events: &[ScrcpyVideoEvent],
    converter: &mut AnnexBToAvcc,
    shared_size: &Mutex<Option<(u32, u32)>>,
    shared_codec: &Mutex<Option<String>>,
    sink: &EventSink,
    out_screen: &mut Option<DeviceScreen>,
) -> bool {
    for event in events {
        match event {
            ScrcpyVideoEvent::Meta(_) => {}
            ScrcpyVideoEvent::Codec(codec) if *codec != SCRCPY_CODEC_H264 => {
                sink(StreamEvent::Ended(Some("unsupported_codec".to_owned())));
                return true;
            }
            ScrcpyVideoEvent::Codec(_) => {}
            ScrcpyVideoEvent::Disabled { .. } => {
                sink(StreamEvent::Ended(Some("video_disabled".to_owned())));
                return true;
            }
            ScrcpyVideoEvent::Session { width, height } => {
                if let Ok(mut guard) = shared_size.lock() {
                    *guard = Some((*width, *height));
                }
                converter.reset();
                if let Some(screen) = current_scrcpy_screen(shared_size, shared_codec) {
                    *out_screen = Some(screen.clone());
                    sink(StreamEvent::Screen(screen));
                }
            }
            ScrcpyVideoEvent::Packet { config, key, data } => {
                let unit = converter.push(data);
                if let Some(desc) = unit.description {
                    if let Ok(mut guard) = shared_codec.lock() {
                        *guard = Some(desc.codec);
                    }
                    sink(StreamEvent::Frame {
                        kind: StreamFrameKind::Description,
                        data: desc.config,
                    });
                    if let Some(screen) = current_scrcpy_screen(shared_size, shared_codec) {
                        *out_screen = Some(screen.clone());
                        sink(StreamEvent::Screen(screen));
                    }
                }
                if !config && !unit.data.is_empty() {
                    sink(StreamEvent::Frame {
                        kind: if unit.key || *key {
                            StreamFrameKind::Key
                        } else {
                            StreamFrameKind::Delta
                        },
                        data: unit.data,
                    });
                }
            }
        }
    }
    false
}

fn current_scrcpy_screen(
    shared_size: &Mutex<Option<(u32, u32)>>,
    shared_codec: &Mutex<Option<String>>,
) -> Option<DeviceScreen> {
    let (width, height) = shared_size.lock().ok().and_then(|s| *s)?;
    let codec = shared_codec.lock().ok().and_then(|c| c.clone())?;
    let orientation = if width > height {
        DeviceOrientation::LandscapeLeft
    } else {
        DeviceOrientation::Portrait
    };
    Some(DeviceScreen {
        width,
        height,
        orientation,
        codec,
    })
}

fn write_scrcpy_input(
    stream: &mut TcpStream,
    size: Option<(u32, u32)>,
    input: &WireDeviceInput,
    clipboard_seq: &mut u64,
) {
    match input {
        WireDeviceInput::Tap { x, y } => {
            if let Some((w, h)) = size {
                let _ = stream.write_all(&touch_message(TouchPhase::Begin, 0, *x, *y, w, h));
                let _ = stream.write_all(&touch_message(TouchPhase::End, 0, *x, *y, w, h));
            }
        }
        WireDeviceInput::Touch {
            phase,
            x,
            y,
            finger,
        } => {
            if let Some((w, h)) = size {
                let id = u64::from(finger.unwrap_or(0));
                let _ = stream.write_all(&touch_message(*phase, id, *x, *y, w, h));
            }
        }
        WireDeviceInput::Scroll { x, y, dx, dy } => {
            if let Some((w, h)) = size {
                let _ = stream.write_all(&scroll_message(*x, *y, w, h, *dx, *dy));
            }
        }
        WireDeviceInput::Key { phase, code } => {
            if let Some(keycode) = keycode_for_web_code(code) {
                let _ = stream.write_all(&keycode_message(*phase, keycode));
            }
        }
        WireDeviceInput::Text(text) => {
            let is_ascii = text
                .bytes()
                .all(|b| (0x20..=0x7e).contains(&b) || b == b'\n');
            if is_ascii {
                for chunk in text_chunks(text, SCRCPY_MAX_TEXT_BYTES) {
                    let _ = stream.write_all(&text_message(&chunk));
                }
            } else {
                let seq = *clipboard_seq;
                *clipboard_seq = clipboard_seq.wrapping_add(1);
                let _ = stream.write_all(&clipboard_message(seq, text, true));
            }
        }
        WireDeviceInput::Button(WireDeviceButton::Rotate) => {
            let _ = stream.write_all(&rotate_message());
        }
        WireDeviceInput::Button(WireDeviceButton::Back) => {
            let _ = stream.write_all(&back_message(KeyPhase::Down));
            let _ = stream.write_all(&back_message(KeyPhase::Up));
        }
        WireDeviceInput::Button(other) => {
            if let Some(keycode) = keycode_for_button(*other) {
                let _ = stream.write_all(&keycode_message(KeyPhase::Down, keycode));
                let _ = stream.write_all(&keycode_message(KeyPhase::Up, keycode));
            }
        }
    }
}

fn major_ios_version(os_version: Option<&str>) -> u32 {
    os_version
        .and_then(|v| v.split('.').next())
        .and_then(|head| head.parse::<u32>().ok())
        .unwrap_or(0)
}

fn start_ios_physical_driver(
    tools: &Tools,
    found: &FoundDevice,
    sink: EventSink,
) -> ResultOf<(LiveDriver, Option<DeviceScreen>, bool)> {
    if !is_safe_udid(&found.target) {
        return Err("invalid_request");
    }
    let modern = major_ios_version(found.os_version.as_deref()) >= 27;
    if modern && let Some(xcrun) = tools.xcrun.as_deref() {
        let _ = run_command_bytes(
            xcrun,
            &[
                "devicectl",
                "device",
                "info",
                "ddiServices",
                "--device",
                &found.target,
            ],
            Duration::from_secs(60),
            64 * 1024,
        )?;
    }
    let helper_name = if modern {
        "kettu-ios-device"
    } else {
        "kettu-ios-usb-capture"
    };
    let helper = helper_path(helper_name).ok_or("agent_unavailable")?;
    let mut cmd = build_command(&helper);
    cmd.args(["stream", "--udid", &found.target])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|_| "agent_unavailable")?;
    let mut stdin = child.stdin.take().ok_or("request_failed")?;
    let mut stdout = child.stdout.take().ok_or("request_failed")?;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let hid_available = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel::<DriverCommand>();
    let stop_read = stop_flag.clone();
    let hid_read = hid_available.clone();
    let sink_read = sink.clone();

    let reader_thread = thread::Builder::new()
        .name("desktop-ios-read".into())
        .spawn(move || {
            let mut reader = FrameReader::new();
            let mut buf = vec![0u8; 64 * 1024];
            while !stop_read.load(Ordering::Acquire) {
                match stdout.read(&mut buf) {
                    Ok(0) => {
                        if !stop_read.load(Ordering::Acquire) {
                            sink_read(StreamEvent::Ended(Some("helper_exited".to_owned())));
                        }
                        break;
                    }
                    Ok(n) => match reader.push(&buf[..n]) {
                        Ok(frames) => {
                            for frame in frames {
                                match frame.tag {
                                    FRAME_TAG_DESCRIPTION => sink_read(StreamEvent::Frame {
                                        kind: StreamFrameKind::Description,
                                        data: frame.payload,
                                    }),
                                    FRAME_TAG_KEYFRAME => sink_read(StreamEvent::Frame {
                                        kind: StreamFrameKind::Key,
                                        data: frame.payload,
                                    }),
                                    FRAME_TAG_DELTA => sink_read(StreamEvent::Frame {
                                        kind: StreamFrameKind::Delta,
                                        data: frame.payload,
                                    }),
                                    FRAME_TAG_SEED => sink_read(StreamEvent::Frame {
                                        kind: StreamFrameKind::Seed,
                                        data: frame.payload,
                                    }),
                                    FRAME_TAG_SCREEN => {
                                        if let Ok(val) =
                                            serde_json::from_slice::<Value>(&frame.payload)
                                            && val["type"] == "screen"
                                            && let (Some(w), Some(h), Some(codec)) = (
                                                val["width"].as_u64(),
                                                val["height"].as_u64(),
                                                val["codec"].as_str(),
                                            )
                                            && w > 0
                                            && h > 0
                                        {
                                            let orientation = val["orientation"]
                                                .as_str()
                                                .map(DeviceOrientation::from_wire)
                                                .unwrap_or(DeviceOrientation::Portrait);
                                            sink_read(StreamEvent::Screen(DeviceScreen {
                                                width: w as u32,
                                                height: h as u32,
                                                orientation,
                                                codec: codec.to_owned(),
                                            }));
                                        }
                                    }
                                    FRAME_TAG_STATUS => {
                                        if let Ok(val) =
                                            serde_json::from_slice::<Value>(&frame.payload)
                                        {
                                            match val["type"].as_str() {
                                                Some("input") => {
                                                    let avail = val["available"] == true;
                                                    hid_read.store(avail, Ordering::Release);
                                                    sink_read(StreamEvent::InputAvailable(avail));
                                                }
                                                Some("error") => {
                                                    let code = val["code"]
                                                        .as_str()
                                                        .unwrap_or("request_failed")
                                                        .to_owned();
                                                    sink_read(StreamEvent::Ended(Some(code)));
                                                    return;
                                                }
                                                _ => {}
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        Err(_) => {
                            sink_read(StreamEvent::Ended(Some("protocol_error".to_owned())));
                            break;
                        }
                    },
                    Err(_) => {
                        if !stop_read.load(Ordering::Acquire) {
                            sink_read(StreamEvent::Ended(Some("helper_error".to_owned())));
                        }
                        break;
                    }
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        })
        .map_err(|_| "request_failed")?;

    let stop_write = stop_flag.clone();
    let hid_write = hid_available;
    let xcrun_opt = tools.xcrun.clone();
    let udid = found.target.clone();
    let writer_thread = match thread::Builder::new()
        .name("desktop-ios-write".into())
        .spawn(move || {
            while !stop_write.load(Ordering::Acquire) {
                match rx.recv_timeout(SOCKET_POLL_TIMEOUT) {
                    Ok(DriverCommand::Stop) => break,
                    Ok(DriverCommand::RequestKeyframe) => {
                        let frame = encode_json_frame(
                            FRAME_TAG_REQUEST_KEYFRAME,
                            &json!({"type":"keyframe"}),
                        );
                        let _ = stdin.write_all(&frame);
                    }
                    Ok(DriverCommand::Input(input)) => {
                        if !hid_write.load(Ordering::Acquire) {
                            continue;
                        }
                        write_ios_input(&mut stdin, xcrun_opt.as_deref(), &udid, &input);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            // Dropping stdin signals the helper to exit cleanly.
            drop(stdin);
        }) {
        Ok(handle) => handle,
        Err(_) => {
            stop_flag.store(true, Ordering::Release);
            let _ = reader_thread.join();
            return Err("request_failed");
        }
    };

    Ok((
        LiveDriver {
            stop_flag,
            commands: tx,
            threads: vec![writer_thread, reader_thread],
        },
        None,
        false,
    ))
}

fn write_ios_input(
    stdin: &mut std::process::ChildStdin,
    xcrun: Option<&Path>,
    udid: &str,
    input: &WireDeviceInput,
) {
    let mut send = |tag: u8, val: Value| {
        let _ = stdin.write_all(&encode_json_frame(tag, &val));
    };
    match input {
        WireDeviceInput::Tap { x, y } => {
            send(FRAME_TAG_TOUCH, json!({"type":"begin","x":x,"y":y,"id":0}));
            send(FRAME_TAG_TOUCH, json!({"type":"end","x":x,"y":y,"id":0}));
        }
        WireDeviceInput::Touch {
            phase,
            x,
            y,
            finger,
        } => {
            send(
                FRAME_TAG_TOUCH,
                json!({"type":phase.as_str(),"x":x,"y":y,"id":finger.unwrap_or(0)}),
            );
        }
        WireDeviceInput::Scroll { x, y, dx, dy } => {
            let x2 = (*x - *dx * 0.002).clamp(0.0, 1.0);
            let y2 = (*y - *dy * 0.002).clamp(0.0, 1.0);
            send(FRAME_TAG_TOUCH, json!({"type":"begin","x":x,"y":y,"id":0}));
            send(FRAME_TAG_TOUCH, json!({"type":"move","x":x2,"y":y2,"id":0}));
            send(FRAME_TAG_TOUCH, json!({"type":"end","x":x2,"y":y2,"id":0}));
        }
        WireDeviceInput::Key { phase, code } => {
            if let Some(usage) = hid_usage(code) {
                send(FRAME_TAG_KEY, json!({"type":phase.as_str(),"usage":usage}));
            }
        }
        WireDeviceInput::Button(button) => {
            if matches!(
                button,
                WireDeviceButton::Home
                    | WireDeviceButton::Lock
                    | WireDeviceButton::VolumeUp
                    | WireDeviceButton::VolumeDown
            ) {
                send(FRAME_TAG_BUTTON, json!({"button":button.as_str()}));
            }
        }
        WireDeviceInput::Text(text) => {
            let keys: Option<Vec<(u8, bool)>> = text.chars().map(ascii_key).collect();
            if let Some(keys) = keys {
                for (usage, shift) in keys {
                    if shift {
                        send(FRAME_TAG_KEY, json!({"type":"down","usage":0xe1}));
                    }
                    send(FRAME_TAG_KEY, json!({"type":"down","usage":usage}));
                    send(FRAME_TAG_KEY, json!({"type":"up","usage":usage}));
                    if shift {
                        send(FRAME_TAG_KEY, json!({"type":"up","usage":0xe1}));
                    }
                }
            } else if let Some(xcrun) = xcrun {
                let mut cmd = build_command(xcrun);
                cmd.args([
                    "devicectl",
                    "device",
                    "pasteboard",
                    "copy",
                    "--device",
                    udid,
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
                if let Ok(mut child) = cmd.spawn() {
                    if let Some(mut child_in) = child.stdin.take() {
                        let _ = child_in.write_all(text.as_bytes());
                    }
                    if child.wait().is_ok_and(|s| s.success()) {
                        for (phase, usage) in
                            [("down", 0xe3u8), ("down", 0x19), ("up", 0x19), ("up", 0xe3)]
                        {
                            send(FRAME_TAG_KEY, json!({"type":phase,"usage":usage}));
                        }
                    }
                }
            }
        }
    }
}

fn start_ios_simulator_driver(
    tools: &Tools,
    found: &FoundDevice,
    sink: EventSink,
) -> ResultOf<(LiveDriver, Option<DeviceScreen>, bool)> {
    let _xcrun = tools.xcrun.as_deref().ok_or("agent_unavailable")?;
    if !is_safe_udid(&found.target) {
        return Err("invalid_request");
    }
    // Native simctl preview path: screenshots stream through the preview pump while
    // honestly reporting `input: false` when serve-sim is not running.
    let screen = DeviceScreen {
        width: 390,
        height: 844,
        orientation: DeviceOrientation::Portrait,
        codec: "avc1.42e01e".to_owned(),
    };
    let stop_flag = Arc::new(AtomicBool::new(false));
    let (tx, _rx) = mpsc::channel::<DriverCommand>();
    sink(StreamEvent::Screen(screen.clone()));
    sink(StreamEvent::InputAvailable(false));
    Ok((
        LiveDriver {
            stop_flag,
            commands: tx,
            threads: Vec::new(),
        },
        Some(screen),
        false,
    ))
}
