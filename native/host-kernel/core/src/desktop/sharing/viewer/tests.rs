use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::protocol::{ControlDecoder, encode_control, parse_open_meta};
use super::video::{
    FRAME_KIND_H264_CONFIG, FRAME_KIND_H264_DELTA, FRAME_KIND_H264_KEY, FRAME_KIND_JPEG,
    MAX_OUTBOUND_VIDEO_PACKETS, VIDEO_HEADER_BYTES, VIDEO_PROTOCOL_VERSION,
};
use super::{
    HelperStreams, IDLE_SUSPEND_DURATION, MAX_OUTBOUND_CONTROL_MESSAGES, Viewer, ViewerCore,
    ViewerEvent,
};

#[derive(Default)]
struct MockState {
    sent: Vec<Value>,
    inbound: VecDeque<Result<ViewerEvent, &'static str>>,
    fail_control: Option<&'static str>,
}

#[derive(Clone, Default)]
struct MockStreams(Arc<Mutex<MockState>>);

impl MockStreams {
    fn push_control(&self, msg: Value) {
        self.0
            .lock()
            .unwrap()
            .inbound
            .push_back(Ok(ViewerEvent::Control(msg)));
    }

    fn push_video(&self, chunk: Vec<u8>) {
        self.0
            .lock()
            .unwrap()
            .inbound
            .push_back(Ok(ViewerEvent::Video(chunk)));
    }

    fn push_err(&self, err: &'static str) {
        self.0.lock().unwrap().inbound.push_back(Err(err));
    }

    fn sent(&self) -> Vec<Value> {
        self.0.lock().unwrap().sent.clone()
    }

    fn clear_sent(&self) {
        self.0.lock().unwrap().sent.clear();
    }
}

impl HelperStreams for MockStreams {
    fn control(&mut self, msg: &Value) -> Result<(), &'static str> {
        let mut state = self.0.lock().unwrap();
        if let Some(err) = state.fail_control {
            return Err(err);
        }
        state.sent.push(msg.clone());
        Ok(())
    }

    fn poll(&mut self) -> Result<Option<ViewerEvent>, &'static str> {
        match self.0.lock().unwrap().inbound.pop_front() {
            Some(Ok(ev)) => Ok(Some(ev)),
            Some(Err(err)) => Err(err),
            None => Ok(None),
        }
    }
}

fn sample_displays() -> Vec<Value> {
    vec![
        json!({
            "id": 100,
            "index": 0,
            "name": "Primary\nMonitor",
            "width": 1920,
            "height": 1080,
            "scaleFactor": 1.0,
            "primary": true
        }),
        json!({
            "id": 200,
            "index": 1,
            "name": "Side Monitor",
            "width": 2560,
            "height": 1440,
            "scaleFactor": 2.0,
            "primary": false
        }),
    ]
}

fn open_mock(
    meta: Value,
    allow_control: bool,
) -> Result<(ViewerCore<MockStreams>, MockStreams), &'static str> {
    let streams = MockStreams::default();
    let parsed = parse_open_meta(&meta)?;
    let core = ViewerCore::open_with_streams(
        streams.clone(),
        &sample_displays(),
        "dev-owner-1".to_owned(),
        "Owner\tLaptop".to_owned(),
        parsed,
        allow_control,
    )?;
    Ok((core, streams))
}

fn decode_control(bytes: &[u8]) -> Value {
    let mut dec = ControlDecoder::default();
    let mut msgs = dec.push(bytes).expect("valid control frame");
    assert_eq!(msgs.len(), 1);
    msgs.pop().unwrap()
}

fn make_video_packet(
    kind: u8,
    display_index: u8,
    flags: u8,
    seq: u32,
    timestamp_us: u64,
    width: u16,
    height: u16,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(VIDEO_HEADER_BYTES + payload.len());
    out.push(VIDEO_PROTOCOL_VERSION);
    out.push(kind);
    out.push(display_index);
    out.push(flags);
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&timestamp_us.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

#[test]
fn viewer_type_is_send() {
    fn assert_send<T: Send>() {}
    assert_send::<Viewer>();
}

#[test]
fn open_meta_validates_strictly_and_advertises_no_clipboard() {
    assert_eq!(
        parse_open_meta(&json!({"mode": "view"})),
        Err("invalid_request")
    );
    assert_eq!(
        parse_open_meta(&json!({"viewerId": "../bad"})),
        Err("invalid_request")
    );
    assert_eq!(
        parse_open_meta(&json!({"viewerId": "rd_1", "agent": {"id": "a"}})),
        Err("invalid_request")
    );
    assert_eq!(
        parse_open_meta(&json!({"viewerId": "rd_1", "displayIndex": 16})),
        Err("invalid_request")
    );
    assert_eq!(
        parse_open_meta(&json!({"viewerId": "rd_1", "codec": "vp9"})),
        Err("invalid_request")
    );

    // Native GPUI client opens in view mode with jpeg codec and clipboard offered.
    let (mut core, streams) = open_mock(
        json!({
            "viewerId": "rd_abcdef0123456789",
            "mode": "view",
            "codec": "jpeg",
            "quality": "crisp",
            "localCursor": false,
            "clipboard": true,
            "displayIndex": 1
        }),
        true,
    )
    .expect("open succeeds");

    assert_eq!(core.id(), "rd_abcdef0123456789");
    assert!(!core.controlling());

    let sent = streams.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["type"], "session.start");
    assert_eq!(sent[0]["mode"], "view");
    assert_eq!(sent[0]["codec"], "jpeg");
    assert_eq!(sent[0]["displayIndex"], 1);
    assert_eq!(sent[0]["transportHint"], "direct");

    let (is_ctrl, bytes) = core.poll_at(Instant::now()).unwrap().unwrap();
    assert!(is_ctrl);
    let ready = decode_control(&bytes);
    assert_eq!(ready["type"], "session.ready");
    assert_eq!(ready["viewerId"], "rd_abcdef0123456789");
    assert_eq!(ready["mode"], "view");
    assert_eq!(ready["codec"], "jpeg");
    assert_eq!(ready["clipboard"], false);
    assert_eq!(ready["agentOperator"], Value::Null);
    assert_eq!(ready["activeController"], Value::Null);
    assert_eq!(ready["activeDisplayIndex"], 1);
    assert_eq!(ready["displays"][0]["name"], "Primary Monitor");
}

#[test]
fn denied_control_transition_cannot_forward_input_in_the_same_batch() {
    let (mut core, streams) = open_mock(
        json!({"viewerId":"rd_exclusive", "mode":"view", "codec":"jpeg"}),
        true,
    )
    .unwrap();
    streams.clear_sent();
    let mut batch = encode_control(&json!({"type":"session.setMode", "mode":"control"})).unwrap();
    batch.extend(
        encode_control(&json!({
            "type":"input",
            "event":{"kind":"key","code":"KeyA","action":"down"}
        }))
        .unwrap(),
    );
    assert_eq!(
        core.receive_checked(&batch, |controlling| {
            if controlling { Err("busy") } else { Ok(()) }
        }),
        Err("busy")
    );
    assert!(streams.sent().is_empty());
    assert!(!core.controlling());
}

#[test]
fn view_only_policy_cannot_escalate_or_inject_input() {
    let (mut core, streams) = open_mock(
        json!({"viewerId": "rd_viewonly", "mode": "control", "codec": "jpeg"}),
        false,
    )
    .expect("open succeeds in view mode");

    assert!(!core.controlling());
    let _ = core.poll_at(Instant::now()).unwrap();
    streams.clear_sent();

    // Attempt escalation via setMode and takeOver.
    core.receive(&encode_control(&json!({"type": "session.setMode", "mode": "control"})).unwrap())
        .unwrap();
    core.receive(&encode_control(&json!({"type": "session.takeOver"})).unwrap())
        .unwrap();
    // Attempt input and releaseAll while view-only.
    core.receive(
        &encode_control(&json!({
            "type": "input",
            "event": {"kind": "key", "code": "KeyA", "action": "down"}
        }))
        .unwrap(),
    )
    .unwrap();
    core.receive(&encode_control(&json!({"type": "input.releaseAll"})).unwrap())
        .unwrap();

    assert!(!core.controlling());
    assert!(streams.sent().is_empty());

    let (is_ctrl, bytes) = core.poll_at(Instant::now()).unwrap().unwrap();
    assert!(is_ctrl);
    let mode_msg = decode_control(&bytes);
    assert_eq!(mode_msg["type"], "mode.changed");
    assert_eq!(mode_msg["mode"], "view");
    assert_eq!(mode_msg["activeController"], Value::Null);
}

#[test]
fn control_input_validation_rejects_bad_coords_extra_fields_agent_and_clipboard() {
    let (mut core, streams) = open_mock(
        json!({"viewerId": "rd_ctrl", "mode": "control", "codec": "h264"}),
        true,
    )
    .expect("open succeeds");
    assert!(core.controlling());
    let _ = core.poll_at(Instant::now()).unwrap();
    streams.clear_sent();

    let rejected = [
        json!({"type": "input", "event": {"kind": "mouseMove", "x": -0.01, "y": 0.5}}),
        json!({"type": "input", "event": {"kind": "mouseMove", "x": 1.01, "y": 0.5}}),
        json!({"type": "input", "event": {"kind": "mouseMove", "x": 0.5, "y": 0.5, "extra": 1}}),
        json!({"type": "input", "event": {"kind": "mouseMoveRel", "dx": 10001, "dy": 0}}),
        json!({"type": "input", "event": {"kind": "wheel", "deltaX": 0, "deltaY": 10, "x": 0.5}}),
        json!({"type": "input", "event": {"kind": "key", "code": "1BadCode", "action": "down"}}),
        json!({"type": "input", "event": {"kind": "key", "code": "KeyA", "action": "down", "modifiers": ["super"]}}),
        json!({"type": "input", "event": {"kind": "text", "text": ""}}),
        json!({"type": "input", "event": {"kind": "text", "text": "a\0b"}}),
        json!({"type": "input", "event": {"kind": "text", "text": "a".repeat(4097)}}),
        json!({"type": "clipboard", "id": 1, "part": 0, "parts": 1, "text": "secret", "paste": true}),
        json!({"type": "computer_screen_act", "action": "click"}),
        json!({"type": "rd.disconnectAll"}),
        json!({"type": "quit"}),
        json!({"type": "session.selectDisplay", "displayIndex": 9}),
    ];

    for bad in rejected {
        core.receive(&encode_control(&bad).unwrap()).unwrap();
    }
    assert!(streams.sent().is_empty());

    // Valid split-chunk input passes cleanly.
    let valid_frame = encode_control(&json!({
        "type": "input",
        "event": {"kind": "key", "code": "KeyA", "action": "down", "modifiers": ["ctrl", "ctrl"]}
    }))
    .unwrap();
    core.receive(&valid_frame[..3]).unwrap();
    core.receive(&valid_frame[3..]).unwrap();

    let sent = streams.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["type"], "input");
    assert_eq!(sent[0]["event"]["code"], "KeyA");
    assert_eq!(sent[0]["event"]["modifiers"], json!(["ctrl"]));
}

#[test]
fn framing_errors_fail_closed() {
    let (mut core, _) = open_mock(json!({"viewerId": "rd_frame"}), true).unwrap();
    assert_eq!(core.receive(&0u32.to_be_bytes()), Err("invalid_frame"));
    // Once failed, decoder stays failed.
    let ok_frame = encode_control(&json!({"type": "video.requestKeyframe"})).unwrap();
    assert_eq!(core.receive(&ok_frame), Err("invalid_frame"));

    let (mut core2, _) = open_mock(json!({"viewerId": "rd_frame2"}), true).unwrap();
    assert_eq!(
        core2.receive(&(65_537u32).to_be_bytes()),
        Err("frame_too_large")
    );
}

#[test]
fn pause_mode_drop_and_drop_release_held_inputs_promptly() {
    let (mut core, streams) = open_mock(
        json!({"viewerId": "rd_rel", "mode": "control", "codec": "jpeg"}),
        true,
    )
    .unwrap();
    let _ = core.poll_at(Instant::now()).unwrap();
    streams.clear_sent();

    // Hold a key and mouse button.
    core.receive(
        &encode_control(&json!({
            "type": "input",
            "event": {"kind": "key", "code": "ShiftLeft", "action": "down"}
        }))
        .unwrap(),
    )
    .unwrap();
    core.receive(
        &encode_control(&json!({
            "type": "input",
            "event": {"kind": "mouseButton", "button": "left", "action": "down", "x": 0.5, "y": 0.5}
        }))
        .unwrap(),
    )
    .unwrap();
    streams.clear_sent();

    // Pausing releases held inputs before forwarding video.pause(true).
    core.receive(&encode_control(&json!({"type": "video.pause", "paused": true})).unwrap())
        .unwrap();
    let sent = streams.sent();
    assert_eq!(sent.len(), 4);
    assert_eq!(sent[0]["event"]["kind"], "mouseButton");
    assert_eq!(sent[0]["event"]["action"], "up");
    assert_eq!(sent[1]["event"]["kind"], "key");
    assert_eq!(sent[1]["event"]["code"], "ShiftLeft");
    assert_eq!(sent[1]["event"]["action"], "up");
    assert_eq!(sent[2]["type"], "input.releaseAll");
    assert_eq!(sent[3], json!({"type": "video.pause", "paused": true}));

    // Input while paused is ignored.
    streams.clear_sent();
    core.receive(
        &encode_control(&json!({
            "type": "input",
            "event": {"kind": "text", "text": "ignored"}
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(streams.sent().is_empty());

    // Resume, hold another key, then drop ViewerCore.
    core.receive(&encode_control(&json!({"type": "video.pause", "paused": false})).unwrap())
        .unwrap();
    core.receive(
        &encode_control(&json!({
            "type": "input",
            "event": {"kind": "key", "code": "ControlLeft", "action": "down"}
        }))
        .unwrap(),
    )
    .unwrap();
    streams.clear_sent();
    drop(core);

    let after_drop = streams.sent();
    assert_eq!(after_drop.len(), 2);
    assert_eq!(after_drop[0]["event"]["code"], "ControlLeft");
    assert_eq!(after_drop[0]["event"]["action"], "up");
    assert_eq!(after_drop[1]["type"], "input.releaseAll");
}

#[test]
fn ping_preserves_integer_sent_at_ms_and_sanitizes_plugin_events() {
    let (mut core, streams) = open_mock(
        json!({"viewerId": "rd_san", "mode": "control", "codec": "jpeg"}),
        true,
    )
    .unwrap();
    let _ = core.poll_at(Instant::now()).unwrap(); // initial session.ready

    // Ping/pong preserves integer sentAtMs for stream.rs RTT calculation.
    core.receive(
        &encode_control(&json!({"type": "session.ping", "id": 7, "sentAtMs": 1234})).unwrap(),
    )
    .unwrap();
    let (is_ctrl, bytes) = core.poll_at(Instant::now()).unwrap().unwrap();
    assert!(is_ctrl);
    let pong = decode_control(&bytes);
    assert_eq!(pong["type"], "session.pong");
    assert_eq!(pong["id"], 7);
    assert_eq!(pong["sentAtMs"].as_u64(), Some(1234));
    assert!(pong["hostTimeMs"].as_u64().is_some());

    // Helper notice with leaked private path is replaced by static safe message;
    // permission_lost also revokes control mode.
    streams.push_control(json!({
        "type": "notice",
        "code": "permission_lost",
        "message": "failed reading C:\\Users\\Alice\\secret\\token.json"
    }));
    // Helper clipboard or unknown message is dropped.
    streams.push_control(json!({
        "type": "clipboard",
        "id": 1,
        "part": 0,
        "parts": 1,
        "text": "should-never-forward"
    }));

    let (_, bytes1) = core.poll_at(Instant::now()).unwrap().unwrap();
    let msg1 = decode_control(&bytes1);
    assert_eq!(msg1["type"], "mode.changed");
    assert_eq!(msg1["mode"], "view");
    assert!(!core.controlling());

    let (_, bytes2) = core.poll_at(Instant::now()).unwrap().unwrap();
    let msg2 = decode_control(&bytes2);
    assert_eq!(msg2["type"], "notice");
    assert_eq!(msg2["code"], "permission_lost");
    let text = msg2["message"].as_str().unwrap();
    assert!(!text.contains("Alice"));
    assert!(!text.contains("token.json"));

    assert!(core.poll_at(Instant::now()).unwrap().is_none());
}

#[test]
fn video_h264_config_replay_and_delta_backpressure_recovery() {
    let (mut core, streams) = open_mock(
        json!({"viewerId": "rd_vid", "mode": "view", "codec": "h264"}),
        false,
    )
    .unwrap();
    let now = Instant::now();
    let _ = core.poll_at(now).unwrap(); // drain initial session.ready and attach video
    streams.clear_sent();

    // Push config + key + more deltas than MAX_OUTBOUND_VIDEO_PACKETS in one chunk.
    let mut chunk = Vec::new();
    chunk.extend_from_slice(&make_video_packet(
        FRAME_KIND_H264_CONFIG,
        0,
        0x02,
        0,
        1000,
        1920,
        1080,
        &[0x01, 0x64, 0x00, 0x28],
    ));
    chunk.extend_from_slice(&make_video_packet(
        FRAME_KIND_H264_KEY,
        0,
        0x02,
        1,
        2000,
        1920,
        1080,
        &[0xaa, 0xbb],
    ));
    for seq in 2..(MAX_OUTBOUND_VIDEO_PACKETS as u32 + 4) {
        chunk.extend_from_slice(&make_video_packet(
            FRAME_KIND_H264_DELTA,
            0,
            0x02,
            seq,
            u64::from(seq) * 16_667,
            1920,
            1080,
            &[0x11, seq as u8],
        ));
    }
    streams.push_video(chunk);

    // Poll first video frame; helper should have received one recovery keyframe request.
    let (is_ctrl, first) = core.poll_at(now).unwrap().unwrap();
    assert!(!is_ctrl);
    assert_eq!(first[1], FRAME_KIND_H264_CONFIG);
    assert_eq!(
        streams
            .sent()
            .iter()
            .filter(|m| m["type"] == "video.requestKeyframe")
            .count(),
        1
    );

    // Drain remaining buffered packets before keyframe arrives.
    let mut drained = vec![first];
    while let Some((false, pkt)) = core.poll_at(now).unwrap() {
        drained.push(pkt);
    }
    assert_eq!(drained.len(), MAX_OUTBOUND_VIDEO_PACKETS);

    // Subsequent delta while waiting for keyframe is dropped; keyframe replays config first.
    streams.push_video(make_video_packet(
        FRAME_KIND_H264_DELTA,
        0,
        0x02,
        99,
        99_000,
        1920,
        1080,
        &[0x22],
    ));
    assert!(core.poll_at(now).unwrap().is_none());

    streams.push_video(make_video_packet(
        FRAME_KIND_H264_KEY,
        0,
        0x02,
        100,
        100_000,
        1920,
        1080,
        &[0xcc, 0xdd],
    ));
    let (is_ctrl_cfg, replayed_cfg) = core.poll_at(now).unwrap().unwrap();
    assert!(!is_ctrl_cfg);
    assert_eq!(replayed_cfg[1], FRAME_KIND_H264_CONFIG);
    let (is_ctrl_key, key_pkt) = core.poll_at(now).unwrap().unwrap();
    assert!(!is_ctrl_key);
    assert_eq!(key_pkt[1], FRAME_KIND_H264_KEY);
    assert_eq!(
        u32::from_be_bytes([key_pkt[4], key_pkt[5], key_pkt[6], key_pkt[7]]),
        100
    );
}

#[test]
fn idle_timeout_and_plugin_stop_emit_closed_reason() {
    let (mut core, _) = open_mock(
        json!({"viewerId": "rd_idle", "mode": "view", "codec": "jpeg"}),
        false,
    )
    .unwrap();
    let start = Instant::now();
    let _ = core.poll_at(start).unwrap(); // session.ready

    core.receive(&encode_control(&json!({"type": "video.pause", "paused": true})).unwrap())
        .unwrap();
    let paused_time = core.paused_at.unwrap();
    let (is_ctrl, bytes) = core
        .poll_at(paused_time + IDLE_SUSPEND_DURATION + Duration::from_secs(1))
        .unwrap()
        .unwrap();
    assert!(is_ctrl);
    let closed = decode_control(&bytes);
    assert_eq!(closed["type"], "session.closed");
    assert_eq!(closed["viewerId"], "rd_idle");
    assert_eq!(closed["reason"], "idle_timeout");
    assert_eq!(
        core.poll_at(paused_time + IDLE_SUSPEND_DURATION + Duration::from_secs(2)),
        Err("idle_timeout")
    );

    let (mut core2, streams2) = open_mock(
        json!({"viewerId": "rd_stop", "mode": "view", "codec": "jpeg"}),
        false,
    )
    .unwrap();
    let _ = core2.poll_at(start).unwrap();
    streams2.push_err("disconnected");
    let (is_ctrl2, bytes2) = core2.poll_at(start).unwrap().unwrap();
    assert!(is_ctrl2);
    let closed2 = decode_control(&bytes2);
    assert_eq!(closed2["type"], "session.closed");
    assert_eq!(closed2["reason"], "plugin_stopped");
    assert_eq!(core2.poll_at(start), Err("plugin_stopped"));
}

#[test]
fn ping_flood_and_jpeg_burst_respect_strict_queue_bounds() {
    let (mut core, streams) = open_mock(
        json!({"viewerId": "rd_bound", "mode": "view", "codec": "jpeg"}),
        false,
    )
    .unwrap();
    for i in 0..(MAX_OUTBOUND_CONTROL_MESSAGES * 3) {
        core.receive(
            &encode_control(&json!({
                "type": "session.ping",
                "id": i as u64,
                "sentAtMs": i as u64
            }))
            .unwrap(),
        )
        .unwrap();
    }
    assert!(core.outbound_control.len() <= MAX_OUTBOUND_CONTROL_MESSAGES);

    let now = Instant::now();
    while let Some((true, _)) = core.poll_at(now).unwrap() {}

    // Burst more JPEG frames than queue cap in one chunk; only newest bounded frames remain.
    let mut burst = Vec::new();
    for seq in 1..=(MAX_OUTBOUND_VIDEO_PACKETS as u32 + 5) {
        burst.extend_from_slice(&make_video_packet(
            FRAME_KIND_JPEG,
            0,
            0x01,
            seq,
            u64::from(seq) * 33_333,
            1280,
            720,
            &[0xff, 0xd8, seq as u8, 0xff, 0xd9],
        ));
    }
    streams.push_video(burst);
    let mut seqs = Vec::new();
    while let Some((false, pkt)) = core.poll_at(now).unwrap() {
        seqs.push(u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]));
    }
    assert_eq!(seqs.len(), MAX_OUTBOUND_VIDEO_PACKETS);
    assert_eq!(*seqs.last().unwrap(), MAX_OUTBOUND_VIDEO_PACKETS as u32 + 5);
}

#[test]
fn displays_changed_stats_ack_and_select_display_release_inputs() {
    let (mut core, streams) = open_mock(
        json!({"viewerId": "rd_disp", "mode": "control", "codec": "jpeg"}),
        true,
    )
    .unwrap();
    let now = Instant::now();
    let _ = core.poll_at(now).unwrap(); // session.ready
    streams.clear_sent();

    // Hold a key and switch display -> held key is released before selectDisplay.
    core.receive(
        &encode_control(&json!({
            "type": "input",
            "event": {"kind": "key", "code": "KeyW", "action": "down"}
        }))
        .unwrap(),
    )
    .unwrap();
    streams.clear_sent();
    core.receive(
        &encode_control(&json!({"type": "session.selectDisplay", "displayIndex": 1})).unwrap(),
    )
    .unwrap();
    let sent = streams.sent();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0]["event"]["code"], "KeyW");
    assert_eq!(sent[0]["event"]["action"], "up");
    assert_eq!(sent[1]["type"], "input.releaseAll");
    assert_eq!(
        sent[2],
        json!({"type": "session.selectDisplay", "displayIndex": 1})
    );

    // Valid video.ack forwards timing metrics to helper.
    streams.clear_sent();
    core.receive(
        &encode_control(&json!({
            "type": "video.ack",
            "seq": 42,
            "recvAtUs": 1_234_567,
            "bytes": 18_432,
            "decodeMs": 3.5
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        streams.sent(),
        vec![json!({
            "type": "video.ack",
            "seq": 42,
            "recvAtUs": 1_234_567,
            "bytes": 18_432,
            "decodeMs": 3.5
        })]
    );

    // Mismatched viewerId session.ready is ignored; displays.changed and stats are sanitized.
    streams.push_control(json!({
        "type": "session.ready",
        "viewerId": "rd_other",
        "displays": [],
        "activeDisplayIndex": 0,
        "codec": "jpeg",
        "hardware": true,
        "width": 640,
        "height": 480
    }));
    streams.push_control(json!({
        "type": "displays.changed",
        "displays": [{
            "id": 7,
            "index": 0,
            "name": "Clean\u{0007}Display",
            "width": 1280,
            "height": 720,
            "scaleFactor": 1.5,
            "primary": true,
            "internalPath": "/private/secret"
        }],
        "activeDisplayIndex": 0
    }));
    streams.push_control(json!({
        "type": "session.stats",
        "fps": 60.0,
        "bitrateBps": 2_000_000,
        "estimatedBandwidthBps": 4_000_000,
        "width": 1280,
        "height": 720,
        "rttMs": 12.0,
        "minRttMs": 10.0,
        "queueDelayMs": 2.0,
        "decodeMs": 3.5,
        "inFlightFrames": 1,
        "inFlightBytes": 16_384,
        "droppedFrames": 0,
        "keyframesLastMinute": 1,
        "idrReasons": {"initial": 1, "reconfigure": 0, "viewerRequest": 0, "postEncodeDrop": 0},
        "timing": {"captureToEncodeMs": 1.0, "encodeMs": 2.5, "encodeToSendMs": 0.5, "sendMs": 0.4},
        "hardware": true,
        "localCursor": false,
        "secretToken": "do-not-leak"
    }));

    let (_, b1) = core.poll_at(now).unwrap().unwrap();
    let d_msg = decode_control(&b1);
    assert_eq!(d_msg["type"], "displays.changed");
    assert_eq!(d_msg["displays"][0]["name"], "Clean Display");
    assert!(d_msg["displays"][0].get("internalPath").is_none());

    let (_, b2) = core.poll_at(now).unwrap().unwrap();
    let s_msg = decode_control(&b2);
    assert_eq!(s_msg["type"], "session.stats");
    assert_eq!(s_msg["estimatedBandwidthBps"].as_u64(), Some(4_000_000));
    assert_eq!(s_msg["timing"]["encodeMs"].as_f64(), Some(2.5));
    assert!(s_msg.get("secretToken").is_none());
}
