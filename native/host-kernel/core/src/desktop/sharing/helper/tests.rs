use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::bus::BusOwner;
use super::protocol::{
    AckPayload, BusFrame, BusFrameDecoder, CONTROL_INIT_WINDOW, FrameType,
    MAX_BUS_CONTROL_PAYLOAD_BYTES, MAX_BUS_FRAME_PAYLOAD_BYTES, PLUGIN_STREAM_BUS_PROTOCOL_VERSION,
    PLUGIN_STREAM_FRAME_HEADER_BYTES, PLUGIN_STREAM_FRAME_MAGIC_0, PLUGIN_STREAM_FRAME_MAGIC_1,
    PLUGIN_STREAM_TOKEN_BYTES, REMOTE_DESKTOP_CONTROL_CHANNEL,
    REMOTE_DESKTOP_MAX_CONTROL_MESSAGE_BYTES, REMOTE_DESKTOP_VIDEO_CHANNEL, RdControlDecoder,
    VIDEO_INIT_WINDOW, decode_ack_payload, decode_credit_payload, encode_bus_frame,
    encode_credit_payload, encode_open_payload, encode_rd_control_message, parse_displays,
    validate_host_to_plugin_control, validate_plugin_to_host_control,
};
use super::{
    HelperBridge, HelperError, HelperRunState, HelperState, LocalHelperBridge, ViewerBus,
    ViewerEvent, ViewerStreams,
};

#[cfg(windows)]
mod test_client {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::{null, null_mut};
    use std::thread;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const ERROR_PIPE_BUSY: u32 = 231;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLastError() -> u32;
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: HANDLE,
        ) -> HANDLE;
    }

    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};

    pub(super) struct LocalTestClient {
        handle: OwnedHandle,
    }

    impl LocalTestClient {
        pub(super) fn connect(path: &str) -> Result<Self, &'static str> {
            let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                // SAFETY: `wide` is NUL-terminated UTF-16.
                let raw = unsafe {
                    CreateFileW(
                        wide.as_ptr(),
                        GENERIC_READ | GENERIC_WRITE,
                        0,
                        null(),
                        OPEN_EXISTING,
                        0,
                        null_mut(),
                    )
                };
                if raw != INVALID_HANDLE_VALUE && !raw.is_null() {
                    // SAFETY: `raw` is a valid newly opened handle.
                    return Ok(Self {
                        handle: unsafe { OwnedHandle::from_raw_handle(raw) },
                    });
                }
                // SAFETY: Reading Win32 last error after CreateFileW.
                let err = unsafe { GetLastError() };
                if err == ERROR_PIPE_BUSY && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
                return Err("connect_failed");
            }
        }

        pub(super) fn write_all(&mut self, mut bytes: &[u8]) -> Result<(), &'static str> {
            while !bytes.is_empty() {
                let mut written: u32 = 0;
                // SAFETY: `bytes` is readable for `bytes.len()` bytes.
                let ok = unsafe {
                    WriteFile(
                        self.handle.as_raw_handle(),
                        bytes.as_ptr(),
                        bytes.len().min(u32::MAX as usize) as u32,
                        &mut written,
                        null_mut(),
                    )
                };
                if ok == 0 || written == 0 {
                    return Err("write_failed");
                }
                bytes = &bytes[written as usize..];
            }
            Ok(())
        }

        pub(super) fn read_some(&mut self, buf: &mut [u8]) -> Result<usize, &'static str> {
            let mut read_bytes: u32 = 0;
            // SAFETY: `buf` is writable for `buf.len()` bytes.
            let ok = unsafe {
                ReadFile(
                    self.handle.as_raw_handle(),
                    buf.as_mut_ptr(),
                    buf.len().min(u32::MAX as usize) as u32,
                    &mut read_bytes,
                    null_mut(),
                )
            };
            if ok == 0 || read_bytes == 0 {
                return Err("eof");
            }
            Ok(read_bytes as usize)
        }
    }
}

#[cfg(unix)]
mod test_client {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    pub(super) struct LocalTestClient {
        stream: UnixStream,
    }

    impl LocalTestClient {
        pub(super) fn connect(path: &str) -> Result<Self, &'static str> {
            let stream = UnixStream::connect(path).map_err(|_| "connect_failed")?;
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
            Ok(Self { stream })
        }

        pub(super) fn write_all(&mut self, bytes: &[u8]) -> Result<(), &'static str> {
            self.stream.write_all(bytes).map_err(|_| "write_failed")
        }

        pub(super) fn read_some(&mut self, buf: &mut [u8]) -> Result<usize, &'static str> {
            match self.stream.read(buf) {
                Ok(0) | Err(_) => Err("eof"),
                Ok(n) => Ok(n),
            }
        }
    }
}

#[cfg(any(windows, unix))]
fn read_next_frame(
    client: &mut test_client::LocalTestClient,
    decoder: &mut BusFrameDecoder,
    pending: &mut Vec<BusFrame>,
) -> Result<BusFrame, &'static str> {
    let mut buf = [0u8; 8192];
    loop {
        if !pending.is_empty() {
            return Ok(pending.remove(0));
        }
        let n = client.read_some(&mut buf)?;
        let frames = decoder.push(&buf[..n])?;
        pending.extend(frames);
    }
}

#[cfg(any(windows, unix))]
fn encode_ok_ack(stream_id: u32, init_window: u32) -> Vec<u8> {
    let payload = serde_json::to_vec(&json!({ "ok": true, "initWindow": init_window })).unwrap();
    encode_bus_frame(FrameType::Ack, stream_id, &payload).unwrap()
}

#[test]
fn trait_bounds_and_default_helper_bridge_bus_none() {
    fn assert_viewer_bus<T: Clone + Send + Sync>() {}
    fn assert_viewer_streams<T: Send>() {}

    assert_viewer_bus::<ViewerBus>();
    assert_viewer_streams::<ViewerStreams>();

    struct MinimalMock;
    impl HelperBridge for MinimalMock {
        fn run_state(&self) -> HelperRunState {
            HelperRunState::Off
        }
        fn state(&self) -> HelperState {
            HelperState::default()
        }
        fn poll_state(&mut self) {}
        fn ensure_started(&mut self, _binary_path: &Path) -> Result<HelperState, HelperError> {
            Err(HelperError::Unavailable)
        }
        fn probe(&mut self) -> Result<HelperState, HelperError> {
            Err(HelperError::Unavailable)
        }
        fn disconnect_all(&mut self) {}
        fn stop(&mut self) {}
    }

    let mock = MinimalMock;
    assert!(mock.bus().is_none());

    let local = LocalHelperBridge::new("win32");
    assert!(local.bus().is_none());
}

#[test]
fn bus_frame_codec_enforces_header_bounds_and_streaming_reassembly() {
    let open_payload = encode_open_payload(
        REMOTE_DESKTOP_CONTROL_CHANNEL,
        CONTROL_INIT_WINDOW,
        &json!({"viewerId": "v1"}),
        "dev-1",
        "Desk",
        "direct",
    )
    .unwrap();
    let f1 = encode_bus_frame(FrameType::Open, 2, &open_payload).unwrap();
    assert_eq!(f1[0], PLUGIN_STREAM_FRAME_MAGIC_0);
    assert_eq!(f1[1], PLUGIN_STREAM_FRAME_MAGIC_1);
    assert_eq!(f1[2], PLUGIN_STREAM_BUS_PROTOCOL_VERSION);
    assert_eq!(f1[3], FrameType::Open as u8);
    assert_eq!(&f1[4..8], &2u32.to_be_bytes());
    assert_eq!(&f1[8..12], &(open_payload.len() as u32).to_be_bytes());

    let credit_bytes = encode_credit_payload(65_536).unwrap();
    assert_eq!(decode_credit_payload(&credit_bytes), Some(65_536));
    assert_eq!(decode_credit_payload(&0u32.to_be_bytes()), None);
    let f2 = encode_bus_frame(FrameType::Credit, 4, &credit_bytes).unwrap();
    let f3 = encode_bus_frame(FrameType::End, 2, &[]).unwrap();

    let mut combined = Vec::new();
    combined.extend_from_slice(&f1);
    combined.extend_from_slice(&f2);
    combined.extend_from_slice(&f3);

    // Feed 3 bytes at a time to verify incremental reassembly.
    let mut decoder = BusFrameDecoder::new();
    let mut decoded = Vec::new();
    for chunk in combined.chunks(3) {
        decoded.extend(decoder.push(chunk).unwrap());
    }
    assert_eq!(decoded.len(), 3);
    assert_eq!(decoded[0].frame_type, FrameType::Open);
    assert_eq!(decoded[0].stream_id, 2);
    assert_eq!(decoded[1].frame_type, FrameType::Credit);
    assert_eq!(decoded[1].stream_id, 4);
    assert_eq!(decoded[2].frame_type, FrameType::End);
    assert!(decoded[2].payload.is_empty());

    // Reject invalid stream id 0 for non-ERROR, oversized payloads, bad CREDIT/END lengths.
    assert!(encode_bus_frame(FrameType::Data, 0, b"x").is_err());
    assert!(encode_bus_frame(FrameType::Error, 0, b"{}").is_ok());
    assert!(encode_bus_frame(FrameType::Credit, 2, &[1, 2, 3]).is_err());
    assert!(encode_bus_frame(FrameType::End, 2, &[1]).is_err());
    assert!(
        encode_bus_frame(
            FrameType::Data,
            2,
            &vec![0u8; MAX_BUS_FRAME_PAYLOAD_BYTES + 1]
        )
        .is_err()
    );
    assert!(
        encode_bus_frame(
            FrameType::Open,
            2,
            &vec![b'a'; MAX_BUS_CONTROL_PAYLOAD_BYTES + 1]
        )
        .is_err()
    );

    // Bad magic fails closed and keeps decoder in failed state.
    let mut bad = BusFrameDecoder::new();
    let mut hdr = [0u8; PLUGIN_STREAM_FRAME_HEADER_BYTES];
    hdr[0] = b'X';
    hdr[1] = b'Y';
    assert!(bad.push(&hdr).is_err());
    assert!(bad.push(&f3).is_err());

    // ACK payload decoding.
    assert_eq!(
        decode_ack_payload(br#"{"ok":true,"initWindow":262144}"#),
        Some(AckPayload::Ok {
            init_window: 262_144
        })
    );
    assert_eq!(
        decode_ack_payload(br#"{"ok":false}"#),
        Some(AckPayload::Err)
    );
    assert_eq!(decode_ack_payload(br#"{"ok":true,"initWindow":0}"#), None);
}

#[test]
fn rd_control_framing_and_strict_validation_work() {
    let start = json!({
        "type": "session.start",
        "viewerId": "v-1",
        "mode": "control",
        "quality": "auto",
        "codec": "h264",
        "displayIndex": 0,
        "mapPrimaryModifier": true,
        "localCursor": true,
        "transportHint": "direct",
    });
    let validated = validate_host_to_plugin_control(&start).unwrap();
    let encoded = encode_rd_control_message(&validated).unwrap();
    let body_len = u32::from_be_bytes([encoded[0], encoded[1], encoded[2], encoded[3]]) as usize;
    assert_eq!(body_len + 4, encoded.len());

    let mut dec = RdControlDecoder::new();
    let mut msgs = Vec::new();
    for piece in encoded.chunks(5) {
        msgs.extend(dec.push(piece).unwrap());
    }
    assert_eq!(msgs, vec![validated]);

    // Clamps normalized coordinates and rejects invalid inputs / extra keys / unknown types.
    let clamped = validate_host_to_plugin_control(&json!({
        "type": "input",
        "event": { "kind": "mouseMove", "x": 1.8, "y": -0.5 }
    }))
    .unwrap();
    assert_eq!(clamped["event"]["x"], 1.0);
    assert_eq!(clamped["event"]["y"], 0.0);

    for bad in [
        json!({"type": "unknown.cmd"}),
        json!({"type": "video.requestKeyframe", "extra": 1}),
        json!({"type": "session.selectDisplay", "displayIndex": 16}),
        json!({"type": "input", "event": {"kind": "key", "code": "1BadCode", "action": "down"}}),
        json!({"type": "input", "event": {"kind": "text", "text": ""}}),
        json!({"type": "input", "event": {"kind": "text", "text": "a".repeat(4097)}}),
        json!({"type": "input", "event": {"kind": "mouseMoveRel", "dx": 20000.0, "dy": 0.0}}),
    ] {
        assert!(validate_host_to_plugin_control(&bad).is_err());
    }

    // Control decoder rejects 0-length and > 64 KiB messages.
    let mut dec_zero = RdControlDecoder::new();
    assert!(dec_zero.push(&0u32.to_be_bytes()).is_err());
    let mut dec_big = RdControlDecoder::new();
    assert!(
        dec_big
            .push(&((REMOTE_DESKTOP_MAX_CONTROL_MESSAGE_BYTES as u32) + 1).to_be_bytes())
            .is_err()
    );

    // Display parsing filters invalid items and preserves valid ones.
    let parsed = parse_displays(&json!([
        {
            "id": 1,
            "index": 0,
            "name": "Primary",
            "width": 1920,
            "height": 1080,
            "scaleFactor": 2.0,
            "primary": true
        },
        {
            "id": 2,
            "index": 99,
            "name": "InvalidIndex",
            "width": 1920,
            "height": 1080,
            "scaleFactor": 1.0,
            "primary": false
        }
    ]))
    .unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0]["name"], "Primary");

    assert!(validate_plugin_to_host_control(&json!({
        "type": "cursor.state",
        "x": 0.5,
        "y": 0.5,
        "visible": true,
        "shape": "arrow",
    })));
    assert!(!validate_plugin_to_host_control(&json!({
        "type": "cursor.state",
        "x": 0.5,
        "y": 0.5,
        "visible": true,
        "shape": "bogus",
    })));
}

#[cfg(any(windows, unix))]
#[test]
fn live_bus_auth_open_control_video_poll_and_drop_input_release() {
    let (mut owner, socket_path, token) = BusOwner::start().unwrap();
    assert_eq!(token.len(), PLUGIN_STREAM_TOKEN_BYTES);
    owner.set_displays(vec![json!({
        "id": 1,
        "index": 0,
        "name": "Main",
        "width": 2560,
        "height": 1440,
        "scaleFactor": 2.0,
        "primary": true
    })]);
    let bus = owner.viewer_bus();
    assert_eq!(bus.displays().len(), 1);

    let received_controls = Arc::new(Mutex::new(Vec::<Value>::new()));
    let received_clone = Arc::clone(&received_controls);
    let path_clone = socket_path.clone();

    let plugin = thread::spawn(move || {
        // First try an invalid token; server must reject it without closing listener.
        if let Ok(mut bad) = test_client::LocalTestClient::connect(&path_clone) {
            let mut wrong = token;
            wrong[0] ^= 0xff;
            let _ = bad.write_all(&wrong);
            let mut sink = [0u8; 16];
            assert!(bad.read_some(&mut sink).is_err());
        }

        // Now connect with the valid 32-byte one-time token.
        let mut client = test_client::LocalTestClient::connect(&path_clone).unwrap();
        client.write_all(&token).unwrap();

        let mut dec = BusFrameDecoder::new();
        let mut pending = Vec::new();

        // Expect OPEN for rd/control (stream 2) and rd/video (stream 4).
        let open_ctrl = read_next_frame(&mut client, &mut dec, &mut pending).unwrap();
        assert_eq!(open_ctrl.frame_type, FrameType::Open);
        assert_eq!(open_ctrl.stream_id, 2);
        let ctrl_json: Value = serde_json::from_slice(&open_ctrl.payload).unwrap();
        assert_eq!(ctrl_json["channel"], REMOTE_DESKTOP_CONTROL_CHANNEL);
        client
            .write_all(&encode_ok_ack(2, CONTROL_INIT_WINDOW))
            .unwrap();

        let open_vid = read_next_frame(&mut client, &mut dec, &mut pending).unwrap();
        assert_eq!(open_vid.frame_type, FrameType::Open);
        assert_eq!(open_vid.stream_id, 4);
        let vid_json: Value = serde_json::from_slice(&open_vid.payload).unwrap();
        assert_eq!(vid_json["channel"], REMOTE_DESKTOP_VIDEO_CHANNEL);
        client
            .write_all(&encode_ok_ack(4, VIDEO_INIT_WINDOW))
            .unwrap();

        // Send a plugin->host control message and a raw video chunk.
        let ready_framed = encode_rd_control_message(&json!({
            "type": "cursor.state",
            "x": 0.25,
            "y": 0.75,
            "visible": true,
            "shape": "pointingHand",
        }))
        .unwrap();
        client
            .write_all(&encode_bus_frame(FrameType::Data, 2, &ready_framed).unwrap())
            .unwrap();
        client
            .write_all(&encode_bus_frame(FrameType::Data, 4, b"RAW_VIDEO_BYTES").unwrap())
            .unwrap();

        // Read host->plugin control messages until END on stream 2, then answer END on stream 4.
        let mut rd_dec = RdControlDecoder::new();
        loop {
            let frame = read_next_frame(&mut client, &mut dec, &mut pending).unwrap();
            if frame.stream_id == 2 && frame.frame_type == FrameType::Data {
                let msgs = rd_dec.push(&frame.payload).unwrap();
                received_clone.lock().unwrap().extend(msgs);
            } else if frame.stream_id == 2 && frame.frame_type == FrameType::End {
                let _ = client.write_all(&encode_bus_frame(FrameType::End, 4, &[]).unwrap());
                break;
            }
        }
    });

    let mut streams = bus.open("v-42", "dev-abc", "Phone").unwrap();

    // Nonblocking poll eventually yields Control and Video events.
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut got_ctrl = false;
    let mut got_video = false;
    while (!got_ctrl || !got_video) && Instant::now() < deadline {
        match streams.poll().unwrap() {
            Some(ViewerEvent::Control(v)) => {
                assert_eq!(v["type"], "cursor.state");
                assert_eq!(v["shape"], "pointingHand");
                got_ctrl = true;
            }
            Some(ViewerEvent::Video(bytes)) => {
                assert_eq!(bytes, b"RAW_VIDEO_BYTES");
                got_video = true;
            }
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
    assert!(got_ctrl && got_video);
    assert_eq!(streams.poll().unwrap(), None);

    // Send held key + mouse button down; Drop must auto-release in reverse order and END control.
    streams
        .control(&json!({
            "type": "input",
            "event": { "kind": "key", "code": "ShiftLeft", "action": "down", "modifiers": ["shift"] }
        }))
        .unwrap();
    streams
        .control(&json!({
            "type": "input",
            "event": { "kind": "mouseButton", "button": "left", "action": "down" }
        }))
        .unwrap();

    drop(streams);
    plugin.join().unwrap();

    let got = received_controls.lock().unwrap();
    assert_eq!(got.len(), 4);
    assert_eq!(got[0]["event"]["code"], "ShiftLeft");
    assert_eq!(got[0]["event"]["action"], "down");
    assert_eq!(got[1]["event"]["button"], "left");
    assert_eq!(got[1]["event"]["action"], "down");
    assert_eq!(got[2]["event"]["button"], "left");
    assert_eq!(got[2]["event"]["action"], "up");
    assert_eq!(got[3]["event"]["code"], "ShiftLeft");
    assert_eq!(got[3]["event"]["action"], "up");

    // Shutdown closes bus cleanly and clears displays.
    owner.shutdown();
    assert!(bus.displays().is_empty());
    assert!(bus.open("v-43", "dev-abc", "Phone").is_err());
    assert!(test_client::LocalTestClient::connect(&socket_path).is_err());
}

#[cfg(any(windows, unix))]
#[test]
fn plugin_protocol_violation_and_outbound_open_are_handled_fail_closed() {
    let (mut owner, socket_path, token) = BusOwner::start().unwrap();
    assert_eq!(token.len(), PLUGIN_STREAM_TOKEN_BYTES);
    let bus = owner.viewer_bus();
    let path_clone = socket_path.clone();

    let plugin = thread::spawn(move || {
        let mut client = test_client::LocalTestClient::connect(&path_clone).unwrap();
        client.write_all(&token).unwrap();

        let mut dec = BusFrameDecoder::new();
        let mut pending = Vec::new();

        // Outbound plugin-initiated OPEN must be rejected with ACK { ok: false }.
        let out_open = encode_open_payload(
            REMOTE_DESKTOP_CONTROL_CHANNEL,
            CONTROL_INIT_WINDOW,
            &json!({}),
            "dev-1",
            "Host",
            "direct",
        )
        .unwrap();
        client
            .write_all(&encode_bus_frame(FrameType::Open, 1, &out_open).unwrap())
            .unwrap();
        let ack = read_next_frame(&mut client, &mut dec, &mut pending).unwrap();
        assert_eq!(ack.frame_type, FrameType::Ack);
        assert_eq!(ack.stream_id, 1);
        assert_eq!(decode_ack_payload(&ack.payload), Some(AckPayload::Err));

        // Corrupt frame magic must provoke ERROR(stream 0) and close the bus.
        client.write_all(b"BAD!MAGIC123").unwrap();
        if let Ok(err_frame) = read_next_frame(&mut client, &mut dec, &mut pending) {
            assert_eq!(err_frame.frame_type, FrameType::Error);
            assert_eq!(err_frame.stream_id, 0);
        }
    });

    plugin.join().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if bus.open("v-1", "dev-1", "Phone").is_err() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(bus.open("v-1", "dev-1", "Phone").is_err());
    owner.shutdown();
}

#[cfg(windows)]
#[test]
fn windows_pipe_enforces_exclusive_first_instance_and_clean_teardown() {
    use super::transport::LocalBusListener;

    let listener = LocalBusListener::bind_random().unwrap();
    let path = listener.socket_path().to_owned();
    assert!(path.starts_with(r"\\.\pipe\kettu-np-"));

    // Second bind on the same pipe name must fail due to FILE_FLAG_FIRST_PIPE_INSTANCE.
    assert!(LocalBusListener::bind_exact(&path).is_err());
    drop(listener);

    // After drop, no dangling pipe exists.
    assert!(test_client::LocalTestClient::connect(&path).is_err());
}

#[cfg(unix)]
#[test]
fn unix_socket_enforces_0600_and_removes_file_on_drop() {
    use std::os::unix::fs::PermissionsExt;

    use super::transport::LocalBusListener;

    let listener = LocalBusListener::bind_random().unwrap();
    let path = listener.socket_path().to_owned();
    let meta = std::fs::metadata(&path).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    drop(listener);
    assert!(!Path::new(&path).exists());
}
