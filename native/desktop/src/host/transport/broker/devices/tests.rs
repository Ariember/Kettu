//! Focused unit tests for the native Rust broker `devices` service.

use super::discovery::{
    FoundDevice, local_directory, parse_adb_devices, parse_devicectl, parse_simctl, parse_wm_size,
};
use super::manager::{DeviceBackend, DeviceManager, ManagerConfig, SessionMeta};
use super::mp4::{RecordedVideoSample, infer_avc_codec, mux_iso_bmff_mp4};
use super::protocol::{
    DeviceAppearance, DeviceControlKind, DeviceKind, DeviceOrientation, DevicePlatform,
    DeviceScreen, DeviceState, KeyPhase, ParsedRequest, TouchPhase, WireDeviceButton,
    WireDeviceEnvironment, WireDeviceInput, generate_opaque_handle, is_valid_opaque_handle,
    parse_request, safe_device_name, safe_file_name, sanitize_problems, sanitize_single_line,
    validate_image_bytes, write_unique_capture,
};
use super::scrcpy::{
    AnnexBToAvcc, FRAME_TAG_SCREEN, FrameReader, SCRCPY_CODEC_H264, ScrcpyVideoEvent,
    ScrcpyVideoReader, ascii_key, encode_json_frame, hid_usage, keycode_message, scroll_message,
    text_chunks, touch_message,
};
use super::stream::{EventSink, LiveDriver, StreamEvent, StreamFrameKind};
use super::*;
use std::collections::HashMap;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

fn make_png(width: u32, height: u32, animated: bool, pad_bytes: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut push_chunk = |kind: &[u8; 4], payload: &[u8]| {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out.extend_from_slice(&[0u8; 4]);
    };
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 6;
    push_chunk(b"IHDR", &ihdr);
    if animated {
        push_chunk(b"acTL", &[0, 0, 0, 2, 0, 0, 0, 0]);
    }
    if pad_bytes > 0 {
        push_chunk(b"IDAT", &vec![0u8; pad_bytes]);
    }
    push_chunk(b"IEND", &[]);
    out
}

fn make_jpeg(width: u16, height: u16) -> Vec<u8> {
    let mut out = vec![0xff, 0xd8, 0xff, 0xc0];
    out.extend_from_slice(&11u16.to_be_bytes());
    out.push(8);
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.push(3);
    out.extend_from_slice(&[1, 0x11, 0, 0xff, 0xd9]);
    out
}

struct MockState {
    env: WireDeviceEnvironment,
    devices: Vec<FoundDevice>,
    appearance: Option<DeviceAppearance>,
    screenshot: Vec<u8>,
    inputs: Vec<(String, WireDeviceInput)>,
    shutdowns: Vec<String>,
    boots: Vec<String>,
}

struct MockBackend {
    state: Mutex<MockState>,
}

impl MockBackend {
    fn new() -> Self {
        Self {
            state: Mutex::new(MockState {
                env: WireDeviceEnvironment {
                    android: true,
                    ios: false,
                    ios_stream: false,
                    problems: vec!["xcode-missing".into()],
                },
                devices: vec![
                    FoundDevice {
                        id: "avd:Pixel_8_API_35".into(),
                        platform: DevicePlatform::Android,
                        kind: DeviceKind::Emulator,
                        name: "Pixel 8 API 35".into(),
                        os_version: Some("15".into()),
                        model: Some("Pixel 8".into()),
                        state: DeviceState::Shutdown,
                        connection: None,
                        problems: vec![],
                        target: "Pixel_8_API_35".into(),
                    },
                    FoundDevice {
                        id: "android:R58N1234567".into(),
                        platform: DevicePlatform::Android,
                        kind: DeviceKind::Physical,
                        name: "R58N1234567".into(),
                        os_version: Some("14".into()),
                        model: None,
                        state: DeviceState::Unavailable,
                        connection: Some("usb"),
                        problems: vec!["usb-debugging-unauthorized".into(), "bogus-problem".into()],
                        target: "R58N1234567".into(),
                    },
                    FoundDevice {
                        id: "ios-sim:00008110-ABCDEF1234".into(),
                        platform: DevicePlatform::Ios,
                        kind: DeviceKind::Simulator,
                        name: "iPhone 16 Pro".into(),
                        os_version: Some("18.2".into()),
                        model: Some("iPhone 16 Pro".into()),
                        state: DeviceState::Booted,
                        connection: None,
                        problems: vec![],
                        target: "00008110-ABCDEF1234".into(),
                    },
                ],
                appearance: Some(DeviceAppearance::Dark),
                screenshot: make_png(390, 844, false, 0),
                inputs: Vec::new(),
                shutdowns: Vec::new(),
                boots: Vec::new(),
            }),
        }
    }
}

impl DeviceBackend for MockBackend {
    fn environment(&self) -> WireDeviceEnvironment {
        self.state.lock().unwrap().env.clone()
    }

    fn list_devices(&self, _from_poll: bool, _now: i64) -> ResultOf<Vec<FoundDevice>> {
        Ok(self.state.lock().unwrap().devices.clone())
    }

    fn boot_device(&self, found: &FoundDevice) -> ResultOf<(String, bool)> {
        let mut st = self.state.lock().unwrap();
        st.boots.push(found.id.clone());
        if found.id == "avd:Pixel_8_API_35" {
            if let Some(dev) = st.devices.iter_mut().find(|d| d.id == found.id) {
                dev.id = "android:emulator-5554".into();
                dev.target = "emulator-5554".into();
                dev.state = DeviceState::Booted;
            }
            return Ok(("android:emulator-5554".into(), true));
        }
        Ok((found.id.clone(), false))
    }

    fn shutdown_device(&self, found: &FoundDevice) -> ResultOf<()> {
        let mut st = self.state.lock().unwrap();
        st.shutdowns.push(found.id.clone());
        if found.id == "android:emulator-5554"
            && let Some(dev) = st.devices.iter_mut().find(|d| d.id == found.id)
        {
            dev.id = "avd:Pixel_8_API_35".into();
            dev.target = "Pixel_8_API_35".into();
            dev.state = DeviceState::Shutdown;
        }
        Ok(())
    }

    fn screenshot(&self, _found: &FoundDevice) -> ResultOf<Vec<u8>> {
        Ok(self.state.lock().unwrap().screenshot.clone())
    }

    fn appearance(&self, _found: &FoundDevice) -> ResultOf<Option<DeviceAppearance>> {
        Ok(self.state.lock().unwrap().appearance)
    }

    fn set_appearance(&self, _found: &FoundDevice, appearance: DeviceAppearance) -> ResultOf<()> {
        self.state.lock().unwrap().appearance = Some(appearance);
        Ok(())
    }

    fn start_stream(
        &self,
        found: &FoundDevice,
        sink: EventSink,
    ) -> ResultOf<(LiveDriver, Option<DeviceScreen>, bool)> {
        let screen = DeviceScreen {
            width: 390,
            height: 844,
            orientation: DeviceOrientation::Portrait,
            codec: "avc1.640028".into(),
        };
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = stop_flag.clone();
        let (tx, rx) = mpsc::channel();
        let _ = found;
        let worker = thread::spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                match rx.recv_timeout(Duration::from_millis(20)) {
                    Ok(super::stream::DriverCommand::Stop) => break,
                    Ok(_) => {}
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        sink(StreamEvent::Screen(screen.clone()));
        sink(StreamEvent::InputAvailable(true));
        Ok((
            LiveDriver::from_parts_for_test(stop_flag, tx, vec![worker]),
            Some(screen),
            true,
        ))
    }

    fn send_direct_input(&self, found: &FoundDevice, input: &WireDeviceInput) -> ResultOf<()> {
        self.state
            .lock()
            .unwrap()
            .inputs
            .push((found.id.clone(), input.clone()));
        Ok(())
    }
}

#[test]
fn protocol_rejects_wire_session_id_unknown_fields_and_invalid_inputs() {
    assert_eq!(
        parse_request(&json!({"action":"list","sessionId":"sess-a"})),
        Err("unexpected_field")
    );
    assert_eq!(
        parse_request(&json!({"action":"list","extra":1})),
        Err("unexpected_field")
    );
    assert_eq!(
        parse_request(&json!({"action":"bogusAction"})),
        Err("unsupported_op")
    );
    assert_eq!(
        parse_request(
            &json!({"action":"open","deviceId":"dev_0123456789ab","revision":1,"confirmed":false})
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        parse_request(&json!({"action":"open","deviceId":"dev_0123456789ab","revision":0})),
        Err("invalid_request")
    );

    let bad_inputs = [
        (json!({"type":"tap","x":-0.1,"y":0.5}), "invalid_request"),
        (json!({"type":"tap","x":0.5,"y":1.1}), "invalid_request"),
        (
            json!({"type":"tap","x":0.5,"y":0.5,"finger":0}),
            "unexpected_field",
        ),
        (
            json!({"type":"touch","phase":"cancel","x":0.5,"y":0.5}),
            "invalid_request",
        ),
        (
            json!({"type":"touch","phase":"begin","x":0.5,"y":0.5,"finger":12}),
            "invalid_request",
        ),
        (json!({"type":"button","button":"power"}), "invalid_request"),
        (json!({"type":"text","text":""}), "empty_text"),
        (
            json!({"type":"text","text":"a".repeat(513)}),
            "text_too_long",
        ),
        (
            json!({"type":"text","text":"hello\nworld"}),
            "invalid_request",
        ),
        (
            json!({"type":"key","phase":"down","code":"KeyA"}),
            "invalid_request",
        ),
    ];
    for (input, expected) in bad_inputs {
        let req = json!({
            "action": "input",
            "deviceId": "dev_0123456789ab",
            "revision": 1,
            "input": input,
        });
        assert_eq!(parse_request(&req), Err(expected));
    }

    assert!(matches!(
        parse_request(&json!({
            "action": "input",
            "deviceId": "dev_0123456789ab",
            "revision": 2,
            "input": {"type":"touch","phase":"begin","x":0.25,"y":0.75,"finger":1}
        })),
        Ok(ParsedRequest::Input {
            input: WireDeviceInput::Touch {
                phase: TouchPhase::Begin,
                finger: Some(1),
                ..
            },
            ..
        })
    ));
}

#[test]
fn sanitization_handles_and_image_validation_enforce_bounds() {
    let handle = generate_opaque_handle().unwrap();
    assert!(is_valid_opaque_handle(&handle));
    assert!(!is_valid_opaque_handle("android:emulator-5554"));
    assert!(!is_valid_opaque_handle("dev_ABCDEF012345"));

    assert_eq!(
        safe_device_name(
            "R58N1234567",
            "android:R58N1234567",
            DevicePlatform::Android,
            DeviceKind::Physical
        ),
        "Android device"
    );
    assert_eq!(
        sanitize_single_line("  \u{202a}Pixel\t8\nPro  ", 120),
        "Pixel 8 Pro"
    );
    assert_eq!(
        sanitize_problems(&[
            "xcode-missing".to_owned(),
            "bogus".to_owned(),
            "xcode-missing".to_owned()
        ]),
        vec!["xcode-missing".to_owned()]
    );
    assert_eq!(safe_file_name("CON.txt", "Device"), "Device");
    assert_eq!(safe_file_name("Pixel: 8 / Pro?", "Device"), "Pixel 8 Pro");

    let good_png = make_png(390, 844, false, 0);
    let (w, h, b64) = validate_image_bytes("image/png", &good_png).unwrap();
    assert_eq!((w, h), (390, 844));
    assert!(!b64.starts_with("data:"));

    assert!(validate_image_bytes("image/png", &make_png(320, 240, true, 0)).is_err());
    assert!(validate_image_bytes("image/png", &make_png(8193, 100, false, 0)).is_err());
    assert!(validate_image_bytes("image/png", &make_png(4000, 3001, false, 0)).is_err());
    assert!(
        validate_image_bytes("image/png", &make_png(320, 240, false, 3 * 1024 * 1024)).is_err()
    );

    let good_jpg = make_jpeg(390, 844);
    assert!(validate_image_bytes("image/png", &good_jpg).is_err());
    let (jw, jh, _) = validate_image_bytes("image/jpeg", &good_jpg).unwrap();
    assert_eq!((jw, jh), (390, 844));

    let dir = tempfile::tempdir().unwrap();
    let c1 =
        write_unique_capture(dir.path(), "Pixel 8", "png", &good_png, 1_735_000_000_000).unwrap();
    let c2 =
        write_unique_capture(dir.path(), "Pixel 8", "png", &good_png, 1_735_000_000_000).unwrap();
    assert_ne!(c1.path, c2.path);
    assert_eq!(std::fs::read(&c1.path).unwrap(), good_png);
}

#[test]
fn mp4_muxer_produces_valid_h264_and_hevc_containers() {
    let avcc = [
        0x01, 0x64, 0x00, 0x28, 0xff, 0xe1, 0x00, 0x04, 0x67, 0x64, 0x00, 0x28, 0x01, 0x00, 0x02,
        0x68, 0xee,
    ];
    assert_eq!(infer_avc_codec(&avcc), "avc1.640028");
    let samples = vec![
        RecordedVideoSample {
            data: vec![0, 0, 0, 4, 0x65, 0x88, 0x84, 0x01],
            key: true,
            at_ms: 1_000,
        },
        RecordedVideoSample {
            data: vec![0, 0, 0, 4, 0x41, 0x9a, 0x02, 0x03],
            key: false,
            at_ms: 1_033,
        },
    ];
    let h264 = mux_iso_bmff_mp4("avc1.640028", &avcc, 390, 844, &samples).unwrap();
    assert_eq!(&h264[4..8], b"ftyp");
    assert!(h264.windows(4).any(|w| w == b"mdat"));
    assert!(h264.windows(4).any(|w| w == b"moov"));
    assert!(h264.windows(4).any(|w| w == b"avc1"));
    assert!(h264.windows(4).any(|w| w == b"avcC"));
    assert!(h264.windows(4).any(|w| w == b"stss"));

    let hevc = mux_iso_bmff_mp4("hvc1.1.6.L153.B0", &[1, 2, 3, 4], 1179, 2556, &samples).unwrap();
    assert!(hevc.windows(4).any(|w| w == b"hvc1"));
    assert!(hevc.windows(4).any(|w| w == b"hvcC"));
    assert!(mux_iso_bmff_mp4("avc1.640028", &avcc, 390, 844, &[]).is_err());
}

#[test]
fn scrcpy_reader_annexb_and_ios_framing_round_trip() {
    let mut reader = ScrcpyVideoReader::new();
    let mut stream = Vec::new();
    stream.push(0x00); // dummy byte
    let mut meta = [0u8; 64];
    meta[..7].copy_from_slice(b"Pixel 8");
    stream.extend_from_slice(&meta);
    stream.extend_from_slice(&SCRCPY_CODEC_H264.to_be_bytes());
    // Session header (0x80)
    stream.extend_from_slice(&[0x80, 0, 0, 0]);
    stream.extend_from_slice(&1080u32.to_be_bytes());
    stream.extend_from_slice(&1920u32.to_be_bytes());
    // Keyframe packet with SPS+PPS+IDR in Annex B
    let annexb = [
        0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, // SPS
        0, 0, 0, 1, 0x68, 0xee, // PPS
        0, 0, 1, 0x65, 0x88, 0x01, // IDR
    ];
    stream.extend_from_slice(&[0x20, 0, 0, 0, 0, 0, 0, 0]);
    stream.extend_from_slice(&(annexb.len() as u32).to_be_bytes());
    stream.extend_from_slice(&annexb);

    let events = reader.push(&stream).unwrap();
    assert_eq!(events[0], ScrcpyVideoEvent::Meta("Pixel 8".into()));
    assert_eq!(events[1], ScrcpyVideoEvent::Codec(SCRCPY_CODEC_H264));
    assert_eq!(
        events[2],
        ScrcpyVideoEvent::Session {
            width: 1080,
            height: 1920
        }
    );
    let ScrcpyVideoEvent::Packet { key, data, .. } = &events[3] else {
        panic!("expected packet");
    };
    assert!(*key);

    let mut conv = AnnexBToAvcc::default();
    let unit = conv.push(data);
    let desc = unit.description.unwrap();
    assert_eq!(desc.codec, "avc1.640028");
    assert!(unit.key);
    assert_eq!(&unit.data[0..4], &3u32.to_be_bytes());
    assert_eq!(&unit.data[4..], &[0x65, 0x88, 0x01]);

    // Control frames & framing helpers
    assert_eq!(keycode_message(KeyPhase::Down, 66)[0], 0);
    assert_eq!(
        touch_message(TouchPhase::Begin, 0, 0.5, 0.5, 100, 200)[0],
        2
    );
    assert_eq!(scroll_message(0.5, 0.5, 100, 200, 0.0, -40.0)[0], 3);
    assert_eq!(text_chunks("你好世界", 6).len(), 2);
    assert_eq!(hid_usage("Enter"), Some(0x28));
    assert_eq!(ascii_key('A'), Some((0x04, true)));

    let encoded = encode_json_frame(FRAME_TAG_SCREEN, &json!({"type":"screen","width":100}));
    let mut fr = FrameReader::new();
    let frames = fr.push(&encoded).unwrap();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].tag, FRAME_TAG_SCREEN);
}

#[test]
fn discovery_parsers_handle_adb_simctl_devicectl_and_local_paths() {
    let adb_out = "List of devices attached\n\
        emulator-5554          device product:sdk_gphone model:Pixel_8_Pro transport_id:1\n\
        R58N1234567            unauthorized usb:1-1\n\
        192.168.1.9:5555       offline\n";
    let rows = parse_adb_devices(adb_out);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].serial, "emulator-5554");
    assert_eq!(rows[0].model.as_deref(), Some("Pixel 8 Pro"));
    assert_eq!(rows[1].state, "unauthorized");
    assert_eq!(rows[2].state, "offline");

    let sim_json = json!({
        "devices": {
            "com.apple.CoreSimulator.SimRuntime.iOS-18-2": [
                {"udid":"AAA-111","name":"iPhone 16","state":"Booted","isAvailable":true,"deviceTypeIdentifier":"com.apple.CoreSimulator.SimDeviceType.iPhone-16"},
                {"udid":"BBB-222","name":"Old","state":"Shutdown","isAvailable":false}
            ],
            "com.apple.CoreSimulator.SimRuntime.watchOS-11-0": [
                {"udid":"CCC-333","name":"Watch","state":"Booted","isAvailable":true}
            ]
        }
    })
    .to_string();
    let sims = parse_simctl(&sim_json).unwrap();
    assert_eq!(sims.len(), 1);
    assert_eq!(sims[0].id, "ios-sim:AAA-111");
    assert_eq!(sims[0].os_version.as_deref(), Some("18.2"));

    let devicectl_json = json!({
        "result": {
            "devices": [{
                "connectionProperties": {"transportType":"localNetwork","pairingState":"unpaired"},
                "deviceProperties": {"name":"Jane's iPhone","osVersionNumber":"18.3","developerModeStatus":"disabled","ddiServicesAvailable":false},
                "hardwareProperties": {"udid":"00008110-1234","reality":"physical","platform":"iOS","marketingName":"iPhone 16 Pro"}
            }]
        }
    })
    .to_string();
    let phys = parse_devicectl(&devicectl_json).unwrap();
    assert_eq!(phys.len(), 1);
    assert_eq!(phys[0].id, "ios:00008110-1234");
    assert!(phys[0].problems.contains(&"not-paired".to_owned()));
    assert!(phys[0].problems.contains(&"developer-mode-off".to_owned()));
    assert!(phys[0].problems.contains(&"ddi-not-mounted".to_owned()));
    assert!(phys[0].problems.contains(&"usb-required".to_owned()));

    assert_eq!(
        parse_wm_size("Physical size: 1080x2400\nOverride size: 720x1600\n"),
        Some((720, 1600))
    );
    assert!(!local_directory(Path::new("platform-tools")));
    #[cfg(windows)]
    assert!(!local_directory(Path::new(
        r"\\example.test\sdk\platform-tools"
    )));
}

#[test]
fn manager_lifecycle_handles_ownership_streaming_recording_and_cleanup() {
    let profile = tempfile::tempdir().unwrap();
    let downloads = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::new());
    let manager = DeviceManager::with_backend(
        backend.clone(),
        ManagerConfig {
            downloads_dir: downloads.path().to_owned(),
            frame_interval_ms: 40,
            list_poll_interval_ms: 5_000,
        },
    );
    let (tx, rx) = bounded(64);
    let mut sessions = HashMap::new();
    sessions.insert(
        "sess-a".into(),
        SessionMeta {
            title: Some("Session A".into()),
            status: "ready".into(),
            archived: false,
        },
    );
    sessions.insert(
        "sess-b".into(),
        SessionMeta {
            title: Some("Checkout Flow".into()),
            status: "running".into(),
            archived: false,
        },
    );
    let mut bound = HashMap::new();
    bound.insert(1, "sess-a".into());
    bound.insert(2, "sess-b".into());
    manager.sync_context(profile.path(), sessions.clone(), &bound, &tx);

    // 1. watchList produces opaque handles and hides raw serials/UDIDs/AVD names.
    let list_a = manager
        .handle(1, "sess-a", ParsedRequest::WatchList, &tx)
        .unwrap();
    let list_text = list_a.to_string();
    assert!(!list_text.contains("R58N1234567"));
    assert!(!list_text.contains("00008110-ABCDEF1234"));
    assert!(!list_text.contains("avd:Pixel_8_API_35"));
    let rev1 = list_a["revision"].as_u64().unwrap();
    let avd_handle = list_a["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "Pixel 8 API 35")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(is_valid_opaque_handle(&avd_handle));

    // 2. Row 2 gets distinct handles; Row 1's handle is rejected on Row 2.
    let list_b = manager
        .handle(2, "sess-b", ParsedRequest::WatchList, &tx)
        .unwrap();
    let rev_b = list_b["revision"].as_u64().unwrap();
    assert_eq!(
        manager.handle(
            2,
            "sess-b",
            ParsedRequest::Open {
                device_id: avd_handle.clone(),
                revision: rev_b,
            },
            &tx,
        ),
        Err("not_found")
    );
    let _ = manager
        .handle(2, "sess-b", ParsedRequest::UnwatchList, &tx)
        .unwrap();

    // 3. Open boots AVD -> serial while preserving the opaque handle and saving device-leases.json.
    let opened = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::Open {
                device_id: avd_handle.clone(),
                revision: rev1,
            },
            &tx,
        )
        .unwrap();
    assert_eq!(opened["targetDeviceId"], avd_handle);
    let booted = opened["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == avd_handle)
        .unwrap();
    assert_eq!(booted["holder"], "here");
    assert_eq!(booted["state"], "booted");
    assert_eq!(booted["bootedByHost"], true);
    assert!(profile.path().join("state/device-leases.json").is_file());

    // 4. Appearance query & toggle.
    let rev2 = opened["revision"].as_u64().unwrap();
    let app = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::Appearance {
                device_id: avd_handle.clone(),
                revision: rev2,
            },
            &tx,
        )
        .unwrap();
    assert_eq!(app["appearance"], "dark");
    let set_app = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::SetAppearance {
                device_id: avd_handle.clone(),
                revision: rev2,
                appearance: DeviceAppearance::Light,
            },
            &tx,
        )
        .unwrap();
    assert_eq!(set_app["appearance"], "light");

    // 5. Watch -> inject seed JPEG + H.264 description/key/delta -> record MP4 + saveScreenshot.
    let watched = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::Watch {
                device_id: avd_handle.clone(),
                revision: rev2,
            },
            &tx,
        )
        .unwrap();
    assert_eq!(watched["stream"]["state"], "live");
    assert_eq!(watched["stream"]["canRecord"], false);

    let avcc = vec![
        0x01, 0x64, 0x00, 0x28, 0xff, 0xe1, 0x00, 0x04, 0x67, 0x64, 0x00, 0x28, 0x01, 0x00, 0x02,
        0x68, 0xee,
    ];
    let key_au = vec![0, 0, 0, 4, 0x65, 0x88, 0x84, 0x01];
    let delta_au = vec![0, 0, 0, 4, 0x41, 0x9a, 0x02, 0x03];
    manager.inject_stream_event(
        "android:emulator-5554",
        StreamEvent::Frame {
            kind: StreamFrameKind::Seed,
            data: make_jpeg(390, 844),
        },
    );
    manager.inject_stream_event(
        "android:emulator-5554",
        StreamEvent::Frame {
            kind: StreamFrameKind::Description,
            data: avcc,
        },
    );
    manager.inject_stream_event(
        "android:emulator-5554",
        StreamEvent::Frame {
            kind: StreamFrameKind::Key,
            data: key_au,
        },
    );
    manager.emit_agent_act("android:emulator-5554", Some((0.4, 0.6)));

    let started_rec = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::StartRecording {
                device_id: avd_handle.clone(),
                revision: rev2,
            },
            &tx,
        )
        .unwrap();
    assert_eq!(started_rec["recording"]["deviceId"], avd_handle);
    manager.inject_stream_event(
        "android:emulator-5554",
        StreamEvent::Frame {
            kind: StreamFrameKind::Delta,
            data: delta_au,
        },
    );
    let stopped_rec = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::StopRecording {
                device_id: Some(avd_handle.clone()),
            },
            &tx,
        )
        .unwrap();
    assert!(stopped_rec["recording"].is_null());
    assert_eq!(stopped_rec["savedCapture"]["kind"], "mp4");
    let mp4_path = stopped_rec["savedCapture"]["path"].as_str().unwrap();
    let mp4_bytes = std::fs::read(mp4_path).unwrap();
    assert_eq!(&mp4_bytes[4..8], b"ftyp");

    let saved_shot = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::SaveScreenshot {
                device_id: avd_handle.clone(),
                revision: rev2,
            },
            &tx,
        )
        .unwrap();
    assert_eq!(saved_shot["savedCapture"]["kind"], "png");

    let _ = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::Ack {
                device_id: avd_handle.clone(),
                seq: 1,
            },
            &tx,
        )
        .unwrap();
    let _ = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::Unwatch {
                device_id: Some(avd_handle.clone()),
            },
            &tx,
        )
        .unwrap();

    // 6. Capture returns validated base64 PNG; agent control blocks input until takeOver.
    let captured = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::Capture {
                device_id: avd_handle.clone(),
                revision: rev2,
            },
            &tx,
        )
        .unwrap();
    assert_eq!(captured["frame"]["width"], 390);
    assert_eq!(captured["frame"]["height"], 844);

    manager.set_agent_control("android:emulator-5554", "sess-a", Some("Codex"));
    let agent_list = manager
        .handle(1, "sess-a", ParsedRequest::List, &tx)
        .unwrap();
    let rev3 = agent_list["revision"].as_u64().unwrap();
    assert_eq!(
        manager.handle(
            1,
            "sess-a",
            ParsedRequest::Input {
                device_id: avd_handle.clone(),
                revision: rev3,
                input: WireDeviceInput::Button(WireDeviceButton::Back),
            },
            &tx,
        ),
        Err("operation_restricted")
    );
    let taken = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::TakeOver {
                device_id: avd_handle.clone(),
                revision: rev3,
            },
            &tx,
        )
        .unwrap();
    let rev4 = taken["revision"].as_u64().unwrap();
    let handed = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::HandBack {
                device_id: avd_handle.clone(),
                revision: rev4,
            },
            &tx,
        )
        .unwrap();
    let rev5 = handed["revision"].as_u64().unwrap();

    // 7. Shutdown tracks AVD rebind and close releases lease.
    let shut = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::Shutdown {
                device_id: avd_handle,
                revision: rev5,
            },
            &tx,
        )
        .unwrap();
    let rebound_id = shut["targetDeviceId"].as_str().unwrap().to_owned();
    let rev6 = shut["revision"].as_u64().unwrap();
    let closed = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::Close {
                device_id: rebound_id.clone(),
                revision: rev6,
                shutdown: false,
            },
            &tx,
        )
        .unwrap();
    let dev_after = closed["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == rebound_id)
        .unwrap();
    assert_eq!(dev_after["holder"], "free");

    // Verify push events arrived on the response channel without panics.
    assert!(rx.try_recv().is_ok());

    // 8. Shutdown cleanly terminates background threads and rejects subsequent requests.
    manager.shutdown();
    assert_eq!(
        manager.handle(1, "sess-a", ParsedRequest::List, &tx),
        Err("request_failed")
    );
}

fn drain_device_events(rx: &Receiver<Event>) -> Vec<Value> {
    let mut out = Vec::new();
    while let Ok(Ok(Response {
        update: Update::Service(frame),
        ..
    })) = rx.try_recv()
    {
        let (token, payload) = frame.service_reply();
        if token == 0
            && let Ok(data) = payload
        {
            out.push(data);
        }
    }
    out
}

#[test]
fn take_over_interrupts_in_flight_agent_and_blocks_until_hand_back_with_events() {
    let profile = tempfile::tempdir().unwrap();
    let downloads = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::new());
    backend.state.lock().unwrap().devices.push(FoundDevice {
        id: "android:emulator-5554".into(),
        platform: DevicePlatform::Android,
        kind: DeviceKind::Emulator,
        name: "Pixel 8".into(),
        os_version: Some("15".into()),
        model: Some("Pixel 8".into()),
        state: DeviceState::Booted,
        connection: None,
        problems: vec![],
        target: "emulator-5554".into(),
    });
    let manager = DeviceManager::with_backend(
        backend.clone(),
        ManagerConfig {
            downloads_dir: downloads.path().to_owned(),
            frame_interval_ms: 40,
            list_poll_interval_ms: 5_000,
        },
    );
    manager.set_control_wait_ms(600);
    let (tx, rx) = bounded(128);

    let mut sessions = HashMap::new();
    sessions.insert(
        "sess-a".into(),
        SessionMeta {
            title: Some("Session A".into()),
            status: "running".into(),
            archived: false,
        },
    );
    sessions.insert(
        "sess-b".into(),
        SessionMeta {
            title: Some("Session B".into()),
            status: "ready".into(),
            archived: false,
        },
    );
    let mut bound = HashMap::new();
    bound.insert(1, "sess-a".into());
    bound.insert(2, "sess-b".into());
    manager.sync_context(profile.path(), sessions, &bound, &tx);

    let list_a = manager
        .handle(1, "sess-a", ParsedRequest::WatchList, &tx)
        .unwrap();
    let _ = manager
        .handle(2, "sess-b", ParsedRequest::WatchList, &tx)
        .unwrap();
    let _ = drain_device_events(&rx);

    let handle_a = list_a["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "Pixel 8")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Agent claims device through AgentControl -> emits `opened` for owner and `changed` for peer.
    let cancel_1 = Arc::new(AtomicBool::new(false));
    let ctrl_1 = manager
        .owner_with_flag(
            "sess-a",
            "Codex",
            "android:emulator-5554",
            cancel_1.clone(),
            &tx,
        )
        .unwrap();
    ctrl_1.begin_action(true).unwrap();
    ctrl_1.claim_lease().unwrap();
    assert_eq!(
        manager.lease_holder("android:emulator-5554").as_deref(),
        Some("sess-a")
    );
    assert_eq!(
        manager.control_kind("android:emulator-5554"),
        DeviceControlKind::Agent
    );
    let claim_events = drain_device_events(&rx);
    assert!(claim_events.iter().any(|ev| {
        ev["event"] == "opened" && ev["session"] == "sess-a" && ev["deviceId"] == handle_a
    }));
    assert!(
        claim_events
            .iter()
            .any(|ev| ev["event"] == "changed" && ev["session"] == "sess-b")
    );

    // Watch device so `act` events include normalized screen coordinates.
    let after_claim = manager
        .handle(1, "sess-a", ParsedRequest::List, &tx)
        .unwrap();
    let rev = after_claim["revision"].as_u64().unwrap();
    let _ = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::Watch {
                device_id: handle_a.clone(),
                revision: rev,
            },
            &tx,
        )
        .unwrap();
    let _ = drain_device_events(&rx);
    ctrl_1.emit_act(Some((195.0, 422.0)));
    let act_events = drain_device_events(&rx);
    assert!(act_events.iter().any(|ev| {
        ev["event"] == "act"
            && ev["deviceId"] == handle_a
            && ev["at"]["x"] == 0.5
            && ev["at"]["y"] == 0.5
    }));

    // While agent holds control, UI inputs (including TouchPhase::Move) are blocked.
    assert_eq!(
        manager.handle(
            1,
            "sess-a",
            ParsedRequest::Input {
                device_id: handle_a.clone(),
                revision: rev,
                input: WireDeviceInput::Touch {
                    phase: TouchPhase::Move,
                    x: 0.5,
                    y: 0.5,
                    finger: None,
                },
            },
            &tx,
        ),
        Err("operation_restricted")
    );

    // TakeOver interrupts the in-flight agent call and emits `changed` with control == "you".
    let taken = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::TakeOver {
                device_id: handle_a.clone(),
                revision: rev,
            },
            &tx,
        )
        .unwrap();
    let rev_you = taken["revision"].as_u64().unwrap();
    assert!(cancel_1.load(Ordering::Acquire));
    assert_eq!(ctrl_1.map_error("cancelled"), "user_has_control");
    assert_eq!(ctrl_1.check_active(), Err("user_has_control"));
    assert!(!ctrl_1.still_owned());
    let take_events = drain_device_events(&rx);
    assert!(take_events.iter().any(|ev| {
        ev["event"] == "changed"
            && ev["session"] == "sess-a"
            && ev["devices"].as_array().is_some_and(|list| {
                list.iter()
                    .any(|d| d["id"] == handle_a && d["control"] == "you")
            })
    }));
    drop(ctrl_1);

    // User TouchPhase::Move succeeds while user holds control.
    manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::Input {
                device_id: handle_a.clone(),
                revision: rev_you,
                input: WireDeviceInput::Touch {
                    phase: TouchPhase::Move,
                    x: 0.4,
                    y: 0.6,
                    finger: None,
                },
            },
            &tx,
        )
        .unwrap();

    // New agent action blocks while user holds control, and resumes immediately on HandBack.
    let cancel_2 = Arc::new(AtomicBool::new(false));
    let ctrl_2 = manager
        .owner_with_flag("sess-a", "Codex", "android:emulator-5554", cancel_2, &tx)
        .unwrap();
    let resumed = Arc::new(AtomicBool::new(false));
    let resumed_bg = resumed.clone();
    let waiter = thread::spawn(move || {
        let res = ctrl_2.begin_action(true);
        if res.is_ok() {
            resumed_bg.store(true, Ordering::Release);
        }
        res
    });
    thread::sleep(Duration::from_millis(60));
    assert!(
        !resumed.load(Ordering::Acquire),
        "agent must not run concurrently while user has taken over"
    );

    let _ = drain_device_events(&rx);
    let handed = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::HandBack {
                device_id: handle_a.clone(),
                revision: rev_you,
            },
            &tx,
        )
        .unwrap();
    let rev_agent = handed["revision"].as_u64().unwrap();
    assert_eq!(waiter.join().unwrap(), Ok(()));
    assert!(resumed.load(Ordering::Acquire));
    let hand_events = drain_device_events(&rx);
    assert!(hand_events.iter().any(|ev| {
        ev["event"] == "changed"
            && ev["session"] == "sess-a"
            && ev["devices"].as_array().is_some_and(|list| {
                list.iter()
                    .any(|d| d["id"] == handle_a && d["control"] == "agent")
            })
    }));

    // If user keeps control past control_wait_ms, agent action fails with user_has_control.
    let _ = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::TakeOver {
                device_id: handle_a.clone(),
                revision: rev_agent,
            },
            &tx,
        )
        .unwrap();
    manager.set_control_wait_ms(80);
    let cancel_3 = Arc::new(AtomicBool::new(false));
    let ctrl_3 = manager
        .owner_with_flag("sess-a", "Codex", "android:emulator-5554", cancel_3, &tx)
        .unwrap();
    assert_eq!(ctrl_3.begin_action(true), Err("user_has_control"));
    drop(ctrl_3);

    // MCP release_lease releases both lease and control and emits `changed`.
    let _ = drain_device_events(&rx);
    let cancel_4 = Arc::new(AtomicBool::new(false));
    let ctrl_4 = manager
        .owner_with_flag("sess-a", "Codex", "android:emulator-5554", cancel_4, &tx)
        .unwrap();
    assert_eq!(ctrl_4.release_lease(), Ok(true));
    assert_eq!(manager.lease_holder("android:emulator-5554"), None);
    assert_eq!(
        manager.control_kind("android:emulator-5554"),
        DeviceControlKind::Idle
    );
    let release_events = drain_device_events(&rx);
    assert!(
        release_events
            .iter()
            .any(|ev| ev["event"] == "changed" && ev["session"] == "sess-a")
    );
    manager.shutdown();
}

#[test]
fn sync_context_reclaims_row_rebind_deleted_session_and_ended_turn() {
    let profile = tempfile::tempdir().unwrap();
    let downloads = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::new());
    let manager = DeviceManager::with_backend(
        backend,
        ManagerConfig {
            downloads_dir: downloads.path().to_owned(),
            frame_interval_ms: 40,
            list_poll_interval_ms: 5_000,
        },
    );
    let (tx, rx) = bounded(128);

    let mut sessions = HashMap::new();
    sessions.insert(
        "sess-a".into(),
        SessionMeta {
            title: Some("Session A".into()),
            status: "running".into(),
            archived: false,
        },
    );
    sessions.insert(
        "sess-b".into(),
        SessionMeta {
            title: Some("Session B".into()),
            status: "ready".into(),
            archived: false,
        },
    );
    let mut live: std::collections::HashSet<String> = ["sess-a".to_owned(), "sess-b".to_owned()]
        .into_iter()
        .collect();
    let mut bound = HashMap::new();
    bound.insert(1, "sess-a".into());
    bound.insert(2, "sess-b".into());
    manager.sync_context_with_live(profile.path(), sessions.clone(), Some(&live), &bound, &tx);

    let list_a = manager
        .handle(1, "sess-a", ParsedRequest::WatchList, &tx)
        .unwrap();
    let _ = manager
        .handle(2, "sess-b", ParsedRequest::WatchList, &tx)
        .unwrap();
    let sim_handle = list_a["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "iPhone 16 Pro")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let rev = list_a["revision"].as_u64().unwrap();
    let _ = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::Open {
                device_id: sim_handle.clone(),
                revision: rev,
            },
            &tx,
        )
        .unwrap();
    manager.set_agent_control("ios-sim:00008110-ABCDEF1234", "sess-a", Some("Codex"));
    let _ = drain_device_events(&rx);

    // 1. Ending sess-a's turn resets per-turn control back to Idle and broadcasts `changed`.
    sessions.get_mut("sess-a").unwrap().status = "ready".into();
    manager.sync_context_with_live(profile.path(), sessions.clone(), Some(&live), &bound, &tx);
    assert_eq!(
        manager.control_kind("ios-sim:00008110-ABCDEF1234"),
        DeviceControlKind::Idle
    );
    assert_eq!(
        manager
            .lease_holder("ios-sim:00008110-ABCDEF1234")
            .as_deref(),
        Some("sess-a")
    );
    let end_turn_events = drain_device_events(&rx);
    assert!(
        end_turn_events
            .iter()
            .any(|ev| ev["event"] == "changed" && ev["session"] == "sess-a")
    );

    // 2. Deleting sess-a and rebinding row 1 cancels pending agent calls, reclaims lease,
    //    and pushes `changed` with holder == "free" to row 2.
    let pending_cancel = Arc::new(AtomicBool::new(false));
    let _ctrl = manager
        .owner_with_flag(
            "sess-a",
            "Codex",
            "ios-sim:00008110-ABCDEF1234",
            pending_cancel.clone(),
            &tx,
        )
        .unwrap();
    sessions.remove("sess-a");
    live.remove("sess-a");
    live.insert("sess-c".into());
    sessions.insert(
        "sess-c".into(),
        SessionMeta {
            title: Some("Session C".into()),
            status: "ready".into(),
            archived: false,
        },
    );
    bound.insert(1, "sess-c".into());
    manager.sync_context_with_live(profile.path(), sessions, Some(&live), &bound, &tx);
    assert!(pending_cancel.load(Ordering::Acquire));
    assert_eq!(manager.lease_holder("ios-sim:00008110-ABCDEF1234"), None);
    let delete_events = drain_device_events(&rx);
    assert!(delete_events.iter().any(|ev| {
        ev["event"] == "changed"
            && ev["session"] == "sess-b"
            && ev["devices"].as_array().is_some_and(|list| {
                list.iter()
                    .any(|d| d["name"] == "iPhone 16 Pro" && d["holder"] == "free")
            })
    }));
    // Stale row 1 handle from sess-a is rejected after rebind.
    assert_eq!(
        manager.handle(
            1,
            "sess-c",
            ParsedRequest::Close {
                device_id: sim_handle,
                revision: rev,
                shutdown: false,
            },
            &tx,
        ),
        Err("conflict")
    );
    manager.shutdown();
}

#[test]
fn failed_lease_write_denies_agent_claim() {
    let profile = tempfile::tempdir().unwrap();
    let manager = DeviceManager::with_backend(
        Arc::new(MockBackend::new()),
        ManagerConfig {
            downloads_dir: profile.path().to_owned(),
            frame_interval_ms: 40,
            list_poll_interval_ms: 5_000,
        },
    );
    let (tx, _rx) = bounded(32);
    manager.sync_context(profile.path(), HashMap::new(), &HashMap::new(), &tx);
    std::fs::create_dir_all(profile.path().join("state/device-leases.json")).unwrap();
    let id = "android:emulator-5554";
    let control = manager
        .owner_with_flag("sess-a", "Codex", id, Arc::new(AtomicBool::new(false)), &tx)
        .unwrap();
    assert_eq!(control.claim_lease(), Err("operation_restricted"));
    assert_eq!(manager.lease_holder(id), None);
    manager.shutdown();
}

#[test]
fn revoke_device_leases_stops_ui_lease_avd_alias_recording_and_cancels_agent() {
    let profile = tempfile::tempdir().unwrap();
    let downloads = tempfile::tempdir().unwrap();
    let backend = Arc::new(MockBackend::new());
    let manager = DeviceManager::with_backend(
        backend,
        ManagerConfig {
            downloads_dir: downloads.path().to_owned(),
            frame_interval_ms: 40,
            list_poll_interval_ms: 5_000,
        },
    );
    let (tx, rx) = bounded(128);

    let mut sessions = HashMap::new();
    sessions.insert(
        "sess-a".into(),
        SessionMeta {
            title: Some("Session A".into()),
            status: "running".into(),
            archived: false,
        },
    );
    sessions.insert(
        "sess-b".into(),
        SessionMeta {
            title: Some("Session B".into()),
            status: "ready".into(),
            archived: false,
        },
    );
    let mut bound = HashMap::new();
    bound.insert(1, "sess-a".into());
    bound.insert(2, "sess-b".into());
    manager.sync_context(profile.path(), sessions, &bound, &tx);

    // Boot AVD -> android:emulator-5554 on sess-a and start watching + recording.
    let list_a = manager
        .handle(1, "sess-a", ParsedRequest::WatchList, &tx)
        .unwrap();
    let avd_handle = list_a["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "Pixel 8 API 35")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let opened_a = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::Open {
                device_id: avd_handle.clone(),
                revision: list_a["revision"].as_u64().unwrap(),
            },
            &tx,
        )
        .unwrap();
    let rev_a = opened_a["revision"].as_u64().unwrap();
    let _ = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::Watch {
                device_id: avd_handle.clone(),
                revision: rev_a,
            },
            &tx,
        )
        .unwrap();
    manager.inject_stream_event(
        "android:emulator-5554",
        StreamEvent::Frame {
            kind: StreamFrameKind::Description,
            data: vec![
                0x01, 0x64, 0x00, 0x28, 0xff, 0xe1, 0x00, 0x04, 0x67, 0x64, 0x00, 0x28, 0x01, 0x00,
                0x02, 0x68, 0xee,
            ],
        },
    );
    manager.inject_stream_event(
        "android:emulator-5554",
        StreamEvent::Frame {
            kind: StreamFrameKind::Key,
            data: vec![0, 0, 0, 4, 0x65, 0x88, 0x84, 0x01],
        },
    );
    let _ = manager
        .handle(
            1,
            "sess-a",
            ParsedRequest::StartRecording {
                device_id: avd_handle,
                revision: rev_a,
            },
            &tx,
        )
        .unwrap();

    // Open iOS simulator on sess-b.
    let list_b = manager
        .handle(2, "sess-b", ParsedRequest::WatchList, &tx)
        .unwrap();
    let sim_handle_b = list_b["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "iPhone 16 Pro")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let _ = manager
        .handle(
            2,
            "sess-b",
            ParsedRequest::Open {
                device_id: sim_handle_b,
                revision: list_b["revision"].as_u64().unwrap(),
            },
            &tx,
        )
        .unwrap();

    let cancel_a = Arc::new(AtomicBool::new(false));
    let ctrl_a = manager
        .owner_with_flag(
            "sess-a",
            "Codex",
            "android:emulator-5554",
            cancel_a.clone(),
            &tx,
        )
        .unwrap();
    let _ = drain_device_events(&rx);

    // Revoking for wrong session leaves sess-a untouched.
    let _ =
        manager.revoke_device_leases(profile.path(), Some("sess-b"), "android:emulator-5554", &tx);
    assert!(!cancel_a.load(Ordering::Acquire));
    assert_eq!(
        manager.lease_holder("android:emulator-5554").as_deref(),
        Some("sess-a")
    );

    // Revoking by AVD alias stops booted emulator lease, recording, and agent cancel flag.
    let revoked_ids =
        manager.revoke_device_leases(profile.path(), Some("sess-a"), "avd:Pixel_8_API_35", &tx);
    assert!(revoked_ids.iter().any(|id| id == "avd:Pixel_8_API_35"));
    assert!(revoked_ids.iter().any(|id| id == "android:emulator-5554"));
    assert!(cancel_a.load(Ordering::Acquire));
    // Model the gap between removal under the manager lock and the cancel callback.
    cancel_a.store(false, Ordering::Release);
    assert_eq!(ctrl_a.claim_lease(), Err("cancelled"));
    assert_eq!(manager.lease_holder("android:emulator-5554"), None);
    let persisted: Value = serde_json::from_slice(
        &std::fs::read(profile.path().join("state/device-leases.json")).unwrap(),
    )
    .unwrap();
    assert!(persisted["leases"].get("android:emulator-5554").is_none());
    let revoke_events = drain_device_events(&rx);
    assert!(revoke_events.iter().any(|ev| {
        ev["event"] == "recording" && ev["session"] == "sess-a" && ev["recording"].is_null()
    }));
    assert!(
        revoke_events
            .iter()
            .any(|ev| ev["event"] == "changed" && ev["session"] == "sess-a")
    );
    // Unrelated session's lease stays intact.
    assert_eq!(
        manager
            .lease_holder("ios-sim:00008110-ABCDEF1234")
            .as_deref(),
        Some("sess-b")
    );

    // Global forget (session_id = None) releases sess-b's lease too.
    let _ = manager.revoke_device_leases(profile.path(), None, "ios-sim:00008110-ABCDEF1234", &tx);
    assert_eq!(manager.lease_holder("ios-sim:00008110-ABCDEF1234"), None);
    manager.shutdown();
}
