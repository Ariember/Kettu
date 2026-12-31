//! Focused protocol and behavioral tests grounded in the TypeScript fixtures
//! from `src/shared/remote/{protocol,data-lane,keepalive,acks,relay-regions}.test.ts`
//! and `src/remote-host/{client-disconnect,client-reconnect,link-requests,response-stream}.test.ts`.

use serde_json::{Map, Value, json};

use crate::transport::codec::deflate_raw_bytes;

use super::data_lane::{
    CoreLaneService, DATA_LANE_IDLE_MS, DEFAULT_STREAM_WINDOW_BYTES, DataLaneControlMessage,
    DataLaneError, DataLaneEvent, DataLaneRelayPolicy, LaneTarget, MAX_LANE_META_BYTES,
    parse_data_lane_message,
};
use super::engine::{
    HostSessionEngine, ReconnectPlan, SessionConfig, SessionError, SessionEvent, SessionPhase,
};
use super::keepalive::{ACK_BYTES, ACK_EVERY, ACK_MS, KeepaliveTimings};
use super::protocol::{
    BYTES_FEATURE, BYTES_PER_FRAME, ClosingReason, DATA_LANE_FEATURE, MAX_PACE_MS, MAX_RETRY_MS,
    P2P_DATA_FEATURE, P2pSignal, PATCH_IMAGE_REFS_FEATURE, PortError, PortErrorCode,
    REGIONS_CHANNEL_FEATURE, RESPONSE_STREAM_FEATURE, RESUME_MS, RelayGroup, RelayPreferMessage,
    STANDBY_FEATURE, STRUCTURED_DIFF_FEATURE, SignedRegionList, TURNED_AWAY_MS, WELCOME_TIMEOUT_MS,
    pair_code, pair_commit_digest, parse_closing, parse_hello, parse_welcome,
};
use super::{ChannelFrame, FramePriority};

const DEVICE_ID: &str = "0123456789abcdef0123456789abcdef";
const HOST_DEVICE_ID: &str = "abababababababababababababababab";
const RELAY_ID: &str = "abcdefghijklmnopqrstuvwxyz";
const MAIN_RELAY: &str = "https://relay.kettu.sh";
const VALID_PIN: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

fn desktop_config() -> SessionConfig {
    let mut cfg = SessionConfig::desktop("1.0.0", "Windows 11", "Workstation");
    cfg.account_id = Some("acc_01J9".to_string());
    cfg.main_relay_origin = Some(MAIN_RELAY.to_string());
    cfg
}

fn welcome_fixture() -> Value {
    json!({
        "type": "welcome",
        "protocol": 4,
        "host": {
            "name": "Studio",
            "platform": "darwin",
            "version": "1.0.0",
            "systemName": "Studio.local",
            "deviceId": HOST_DEVICE_ID
        },
        "features": [
            BYTES_FEATURE,
            STANDBY_FEATURE,
            REGIONS_CHANNEL_FEATURE,
            DATA_LANE_FEATURE,
            P2P_DATA_FEATURE,
            STRUCTURED_DIFF_FEATURE,
            PATCH_IMAGE_REFS_FEATURE
        ],
        "role": "owner",
        "device": { "id": DEVICE_ID, "name": "Workstation" },
        "terminal": true,
        "addresses": [{ "host": "192.168.1.20", "port": 9443 }],
        "relay": {
            "id": RELAY_ID,
            "urls": [MAIN_RELAY]
        },
        "resume": "tok_resume_1",
        "account": "acc_01J9",
        "clientId": "550e8400-e29b-41d4-a716-446655440000"
    })
}

#[test]
fn hello_and_welcome_validation_matches_ts_protocol_fixtures() {
    let base_hello = json!({
        "type": "hello",
        "protocol": { "min": 1, "max": 4 },
        "client": { "kind": "ios", "version": "1.0.0", "platform": "iOS 26.1" }
    });

    assert!(parse_hello(&base_hello).is_some());
    assert_eq!(
        parse_hello(&json!({
            "type": "hello",
            "protocol": { "min": 1, "max": 4 },
            "client": { "kind": "ios", "version": "1.0.0", "platform": "iOS 26.1" },
            "account": "acc_01J9"
        }))
        .unwrap()
        .account
        .as_deref(),
        Some("acc_01J9")
    );
    let max_account = "x".repeat(128);
    assert_eq!(
        parse_hello(&json!({
            "type": "hello",
            "protocol": { "min": 1, "max": 4 },
            "client": { "kind": "ios", "version": "1.0.0", "platform": "iOS 26.1" },
            "account": max_account
        }))
        .unwrap()
        .account
        .as_deref()
        .map(str::len),
        Some(128)
    );
    for bad_account in [
        json!(""),
        json!("x".repeat(129)),
        json!("a\nb"),
        json!("a\u{0000}b"),
        json!(42),
        json!(null),
        json!({}),
    ] {
        let mut malformed = base_hello.clone();
        malformed["account"] = bad_account;
        assert!(parse_hello(&malformed).is_none());
    }

    // Welcome account/clientId/deviceId/systemName rules from protocol.test.ts.
    let parsed = parse_welcome(&welcome_fixture()).expect("valid welcome fixture");
    assert_eq!(parsed.protocol, 4);
    assert_eq!(parsed.account.as_deref(), Some("acc_01J9"));
    assert_eq!(
        parsed.client_id.as_deref(),
        Some("550e8400-e29b-41d4-a716-446655440000")
    );
    assert_eq!(parsed.host.system_name.as_deref(), Some("Studio.local"));
    assert_eq!(parsed.host.device_id.as_deref(), Some(HOST_DEVICE_ID));

    // Invalid account reads as None and drops clientId without rejecting welcome.
    let mut bad_acc = welcome_fixture();
    bad_acc["account"] = json!("a\u{0007}b");
    let parsed_bad_acc = parse_welcome(&bad_acc).expect("invalid account should not reject");
    assert!(parsed_bad_acc.account.is_none());
    assert!(parsed_bad_acc.client_id.is_none());

    // clientId without account is ignored.
    let mut no_acc = welcome_fixture();
    no_acc.as_object_mut().unwrap().remove("account");
    let parsed_no_acc = parse_welcome(&no_acc).expect("welcome without account is valid");
    assert!(parsed_no_acc.client_id.is_none());

    // Invalid host.deviceId and empty systemName are ignored without rejecting welcome.
    let mut bad_host_opt = welcome_fixture();
    bad_host_opt["host"]["deviceId"] = json!("not an id");
    bad_host_opt["host"]["systemName"] = json!("");
    let parsed_opt = parse_welcome(&bad_host_opt).expect("bad optional host fields ignored");
    assert!(parsed_opt.host.device_id.is_none());
    assert!(parsed_opt.host.system_name.is_none());

    // Protocol outside 1..=4 or bad device id fails welcome validation.
    let mut bad_proto = welcome_fixture();
    bad_proto["protocol"] = json!(5);
    assert!(parse_welcome(&bad_proto).is_none());
    let mut bad_dev = welcome_fixture();
    bad_dev["device"]["id"] = json!("short");
    assert!(parse_welcome(&bad_dev).is_none());

    // Closing reason fixture.
    assert_eq!(
        parse_closing(&json!({ "type": "closing", "reason": "other_account" })),
        Some(ClosingReason::OtherAccount)
    );
    assert_eq!(
        parse_closing(&json!({ "type": "closing", "reason": "invented_reason" })),
        None
    );
}

#[test]
fn desktop_hello_pairing_and_discovery_enforce_confirmation_before_welcome() {
    let mut engine = HostSessionEngine::new(desktop_config());
    let gen1 = engine.begin_pairing("MacBook Pro", false, 100).unwrap();
    let outbound = engine.drain_outbound();
    assert_eq!(outbound.len(), 1);
    let ChannelFrame::Json(ref hello) = outbound[0].frame else {
        panic!("expected JSON pairing hello");
    };
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["device"]["name"], "Workstation");
    assert_eq!(hello["device"]["model"], "MacBook Pro");
    assert_eq!(hello["account"], "acc_01J9");
    let features = hello["features"].as_array().unwrap();
    assert!(features.contains(&json!(RESPONSE_STREAM_FEATURE)));
    assert!(features.contains(&json!(STRUCTURED_DIFF_FEATURE)));

    // Discovery pairing: commit -> nonce -> reveal + hello -> confirm -> welcome.
    let device_nonce = [0x11u8; 32];
    let host_nonce = [0x22u8; 32];
    let commit = pair_commit_digest(&device_nonce);
    let code = pair_code(
        b"handshake-hash-32-bytes-fixture!",
        &host_nonce,
        &device_nonce,
    );
    assert_eq!(code.len(), 6);
    assert!(code.bytes().all(|b| b.is_ascii_digit()));

    let gen2 = engine.begin_discovery_pairing(&commit, None, true).unwrap();
    assert!(gen2 > gen1);
    let out = engine.drain_outbound();
    assert_eq!(
        out[0].frame,
        ChannelFrame::Json(json!({ "type": "pair-commit", "commit": &commit }))
    );

    // Host sends pair-nonce.
    let nonce_b64 = base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        host_nonce,
    );
    engine
        .on_frame(
            gen2,
            ChannelFrame::Json(json!({ "type": "pair-nonce", "nonce": &nonce_b64 })),
            200,
        )
        .unwrap();
    let events = engine.drain_events();
    assert!(events.contains(&SessionEvent::DiscoveryNonce {
        generation: gen2,
        host_nonce,
    }));

    engine
        .reveal_discovery(gen2, &device_nonce, "Windows PC")
        .unwrap();
    let reveal_out = engine.drain_outbound();
    assert_eq!(reveal_out.len(), 2);
    assert_eq!(
        reveal_out[0].frame,
        ChannelFrame::Json(
            json!({ "type": "pair-reveal", "nonce": base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, device_nonce) })
        )
    );
    let ChannelFrame::Json(ref pairing_hello) = reveal_out[1].frame else {
        panic!("expected pairing hello after pair-reveal");
    };
    assert_eq!(pairing_hello["type"], "hello");

    // Premature welcome before confirm_discovery must be rejected!
    engine
        .on_frame(gen2, ChannelFrame::Json(welcome_fixture()), 300)
        .unwrap();
    let evs = engine.drain_events();
    assert!(
        evs.iter()
            .any(|e| matches!(e, SessionEvent::ProtocolError { .. }))
    );
    assert!(
        evs.iter()
            .any(|e| matches!(e, SessionEvent::CloseTransport { .. }))
    );
    assert!(!engine.is_online());

    // Now confirm properly on a fresh discovery pairing and accept welcome.
    let gen3 = engine.begin_discovery_pairing(&commit, None, true).unwrap();
    let _ = engine.drain_outbound();
    let _ = engine.drain_events();
    engine
        .on_frame(
            gen3,
            ChannelFrame::Json(json!({ "type": "pair-nonce", "nonce": nonce_b64 })),
            400,
        )
        .unwrap();
    engine
        .reveal_discovery(gen3, &device_nonce, "Windows PC")
        .unwrap();
    engine.confirm_discovery(gen3).unwrap();
    let confirm_frames = engine.drain_outbound();
    assert_eq!(
        confirm_frames.last().unwrap().frame,
        ChannelFrame::Json(json!({ "type": "pair-confirm" }))
    );
    engine
        .on_frame(gen3, ChannelFrame::Json(welcome_fixture()), 500)
        .unwrap();
    assert!(engine.is_online());
}

#[test]
fn requests_wire_ids_cancellation_timeouts_and_pre_adopt_rpc() {
    let mut engine = HostSessionEngine::new(desktop_config());
    let gen1 = engine.begin_connect(false, 1_000).unwrap();
    let _ = engine.drain_outbound();
    engine
        .on_frame(gen1, ChannelFrame::Json(welcome_fixture()), 1_050)
        .unwrap();
    let _ = engine.drain_events();

    // Pre-adopt RPC uses id=0 and does not advance wire IDs.
    engine
        .send_pre_adopt_rpc(
            gen1,
            "account.attach",
            json!({ "mode": "new" }),
            5_000,
            1_100,
        )
        .unwrap();
    assert_eq!(
        engine.send_pre_adopt_rpc(gen1, "remote.removeDevice", json!({}), 5_000, 1_100),
        Err(SessionError::PreAdoptRpcBusy)
    );
    let pre_out = engine.drain_outbound();
    assert_eq!(
        pre_out[0].frame,
        ChannelFrame::Json(json!({
            "type": "request",
            "id": 0,
            "method": "account.attach",
            "params": { "mode": "new" }
        }))
    );
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({ "type": "response", "id": 0, "result": { "ok": true } })),
            1_150,
        )
        .unwrap();
    assert_eq!(engine.received_count(), 1);
    assert!(
        engine
            .drain_events()
            .contains(&SessionEvent::PreAdoptResponse {
                generation: gen1,
                result: json!({ "ok": true }),
            })
    );

    // Caller requests map to wire IDs 1, 2, 3.
    let w1 = engine
        .send_request(gen1, 100, "sessions.list", json!({}), Some(2_000), 1_200)
        .unwrap();
    let w2 = engine
        .send_request(gen1, 200, "host.info", json!({}), Some(500), 1_200)
        .unwrap();
    let w3 = engine
        .send_request(gen1, -1, "terminals.list", json!({}), None, 1_200)
        .unwrap();
    assert_eq!((w1, w2, w3), (Some(1), Some(2), Some(3)));
    assert_eq!(engine.pending_request_count(), 3);
    assert_eq!(engine.external_pending_request_count(), 2);
    assert_eq!(
        engine.send_request(gen1, 100, "dup", json!({}), None, 1_200),
        Err(SessionError::DuplicateRequestId(100))
    );
    let _ = engine.drain_outbound();

    // Response for wire ID 1 maps back to caller ID 100.
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({ "type": "response", "id": 1, "result": ["s1"] })),
            1_250,
        )
        .unwrap();
    assert!(engine.drain_events().contains(&SessionEvent::Response {
        generation: gen1,
        id: 100,
        result: json!(["s1"]),
    }));

    // Cancel caller ID -1.
    assert!(engine.cancel_request(gen1, -1, 1_260).unwrap());
    assert!(!engine.cancel_request(gen1, -1, 1_260).unwrap());

    // Timeout caller ID 200 at 1_200 + 500 = 1_700.
    engine.poll(1_700);
    let events = engine.drain_events();
    assert!(events.iter().any(|e| matches!(
        e,
        SessionEvent::RpcError { generation, id: 200, error }
        if *generation == gen1 && error.code == PortErrorCode::Timeout
    )));
    assert_eq!(engine.pending_request_count(), 0);
}

#[test]
fn streamed_response_plain_deflate_and_field_streams_reassemble_and_enforce_bounds() {
    let mut engine = HostSessionEngine::new(desktop_config());
    let gen1 = engine.begin_connect(false, 0).unwrap();
    let _ = engine.drain_outbound();
    engine
        .on_frame(gen1, ChannelFrame::Json(welcome_fixture()), 10)
        .unwrap();
    let _ = engine.drain_events();

    // 1. Deflated response.stream (matching response-stream.test.ts).
    let w1 = engine
        .send_request(gen1, 10, "sessions.open", json!({ "id": "s1" }), None, 20)
        .unwrap()
        .unwrap();
    let _ = engine.drain_outbound();
    let payload_json = json!({ "entries": ["a".repeat(2048), "b".repeat(2048)] });
    let raw = serde_json::to_vec(&payload_json).unwrap();
    let compressed = deflate_raw_bytes(&raw).unwrap();

    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({
                "type": "response.stream",
                "id": w1,
                "stream": 2,
                "size": compressed.len(),
                "encoding": "deflate"
            })),
            30,
        )
        .unwrap();
    let mid = compressed.len() / 2;
    engine
        .on_frame(
            gen1,
            ChannelFrame::Bytes {
                stream: 2,
                data: compressed[..mid].to_vec(),
            },
            31,
        )
        .unwrap();
    engine
        .on_frame(
            gen1,
            ChannelFrame::Bytes {
                stream: 2,
                data: compressed[mid..].to_vec(),
            },
            32,
        )
        .unwrap();
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({ "type": "stream.end", "stream": 2 })),
            33,
        )
        .unwrap();
    assert!(engine.drain_events().contains(&SessionEvent::Response {
        generation: gen1,
        id: 10,
        result: payload_json,
    }));

    // 2. Overflow on a plain response.stream cancels the stream and fails the RPC.
    let w2 = engine
        .send_request(gen1, 11, "files.read", json!({}), None, 40)
        .unwrap()
        .unwrap();
    let _ = engine.drain_outbound();
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({
                "type": "response.stream",
                "id": w2,
                "stream": 4,
                "size": 4
            })),
            41,
        )
        .unwrap();
    engine
        .on_frame(
            gen1,
            ChannelFrame::Bytes {
                stream: 4,
                data: b"12345".to_vec(),
            },
            42,
        )
        .unwrap();
    let evs = engine.drain_events();
    assert!(evs.iter().any(|e| matches!(
        e,
        SessionEvent::RpcError { id: 11, error, .. } if error.code == PortErrorCode::Internal
    )));
    let out = engine.drain_outbound();
    assert!(out.iter().any(|f| {
        f.frame == ChannelFrame::Json(json!({ "type": "stream.cancel", "stream": 4 }))
    }));

    // 3. Response containing `$stream` field reference collects stream bytes.
    let w3 = engine
        .send_request(gen1, 12, "media.read", json!({ "path": "a.png" }), None, 50)
        .unwrap()
        .unwrap();
    let _ = engine.drain_outbound();
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({
                "type": "response",
                "id": w3,
                "result": { "kind": "granted", "bytes": { "$stream": 6, "size": 5 } }
            })),
            51,
        )
        .unwrap();
    engine
        .on_frame(
            gen1,
            ChannelFrame::Bytes {
                stream: 6,
                data: b"hello".to_vec(),
            },
            52,
        )
        .unwrap();
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({ "type": "stream.end", "stream": 6 })),
            53,
        )
        .unwrap();
    let field_events = engine.drain_events();
    assert!(field_events.iter().any(|e| matches!(
        e,
        SessionEvent::ResponseWithStreams { id: 12, streams, .. }
        if streams.get(&6).map(Vec::as_slice) == Some(b"hello".as_slice())
    )));
}

#[test]
fn keepalive_relay_waiting_early_compare_silence_and_acks_exclude_ping_pong() {
    let mut engine = HostSessionEngine::new(desktop_config());
    let gen1 = engine.begin_connect(true, 0).unwrap();
    let _ = engine.drain_outbound();
    engine
        .on_frame(gen1, ChannelFrame::Json(welcome_fixture()), 100)
        .unwrap();
    let _ = engine.drain_events();

    // Inbound ping gets high-priority pong and is NOT counted in acks.
    engine
        .on_frame(gen1, ChannelFrame::Json(json!({ "type": "ping" })), 200)
        .unwrap();
    assert_eq!(engine.received_count(), 0);
    let out = engine.drain_outbound();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].priority, FramePriority::High);
    assert_eq!(out[0].frame, ChannelFrame::Json(json!({ "type": "pong" })));

    // Submit a request -> relay waiting keepalive pings after 3_000ms (200 + 3_000 = 3_200).
    let _ = engine
        .send_request(gen1, 1, "sessions.list", json!({}), None, 200)
        .unwrap();
    let _ = engine.drain_outbound();
    engine.poll(3_199);
    assert!(engine.drain_outbound().is_empty());
    engine.poll(3_200);
    let ping_out = engine.drain_outbound();
    assert_eq!(ping_out.len(), 1);
    assert_eq!(ping_out[0].priority, FramePriority::High);
    assert_eq!(
        ping_out[0].frame,
        ChannelFrame::Json(json!({ "type": "ping" }))
    );
    assert!(engine.ping_pending());

    // +2_000ms (5_200) triggers EarlyPathCompare; +6_000ms (9_200) triggers KeepaliveTimeout.
    engine.poll(5_200);
    assert!(
        engine
            .drain_events()
            .contains(&SessionEvent::EarlyPathCompare { generation: gen1 })
    );
    engine.poll(9_200);
    let timeout_evs = engine.drain_events();
    assert!(timeout_evs.contains(&SessionEvent::KeepaliveTimeout { generation: gen1 }));
    assert!(timeout_evs.contains(&SessionEvent::CloseTransport { generation: gen1 }));

    // Fresh session for ack coalescing & burst thresholds.
    let mut ack_engine = HostSessionEngine::new(desktop_config());
    let g = ack_engine.begin_connect(false, 0).unwrap();
    let _ = ack_engine.drain_outbound();
    ack_engine
        .on_frame(g, ChannelFrame::Json(welcome_fixture()), 10)
        .unwrap();
    let _ = ack_engine.drain_events();

    // One event -> deferred ack at 10 + ACK_MS (50).
    ack_engine
        .on_frame(
            g,
            ChannelFrame::Json(json!({ "type": "event", "event": { "kind": "tick" } })),
            10,
        )
        .unwrap();
    assert!(ack_engine.drain_outbound().is_empty());
    ack_engine.poll(10 + ACK_MS);
    assert_eq!(
        ack_engine.drain_outbound()[0].frame,
        ChannelFrame::Json(json!({ "type": "ack", "received": 1 }))
    );

    // Burst of ACK_EVERY (32) messages flushes immediately without waiting for timer.
    for i in 0..ACK_EVERY {
        ack_engine
            .on_frame(
                g,
                ChannelFrame::Json(json!({ "type": "event", "event": { "seq": i } })),
                100,
            )
            .unwrap();
    }
    let burst_out = ack_engine.drain_outbound();
    assert_eq!(
        burst_out.last().unwrap().frame,
        ChannelFrame::Json(json!({ "type": "ack", "received": 1 + ACK_EVERY }))
    );

    // 4 full stream frames (ACK_BYTES) also flush ack immediately.
    for _ in 0..4 {
        ack_engine
            .on_frame(
                g,
                ChannelFrame::Bytes {
                    stream: 99,
                    data: vec![0u8; ACK_BYTES / 4],
                },
                200,
            )
            .unwrap();
    }
    let bytes_ack = ack_engine.drain_outbound();
    assert_eq!(
        bytes_ack.last().unwrap().frame,
        ChannelFrame::Json(json!({ "type": "ack", "received": 1 + ACK_EVERY + 4 }))
    );
}

#[test]
fn disconnect_resume_replay_expiry_standby_and_generation_fencing() {
    let mut engine = HostSessionEngine::new(desktop_config());
    let gen1 = engine.begin_connect(false, 1_000).unwrap();
    let _ = engine.drain_outbound();
    engine
        .on_frame(gen1, ChannelFrame::Json(welcome_fixture()), 1_050)
        .unwrap();
    let _ = engine.drain_events();

    // Receive 2 host events so acks.received == 2.
    for seq in 0..2 {
        engine
            .on_frame(
                gen1,
                ChannelFrame::Json(json!({ "type": "event", "event": { "seq": seq } })),
                1_100,
            )
            .unwrap();
    }
    let _ = engine.drain_events();

    // Send two requests (wire 1 and wire 2).
    assert_eq!(
        engine
            .send_request(
                gen1,
                10,
                "terminals.input",
                json!({ "data": "read" }),
                None,
                1_110
            )
            .unwrap(),
        Some(1)
    );
    assert_eq!(
        engine
            .send_request(
                gen1,
                20,
                "terminals.input",
                json!({ "data": "ls" }),
                None,
                1_110
            )
            .unwrap(),
        Some(2)
    );
    let _ = engine.drain_outbound();

    // Unexpected transport drop -> resumable Detached state for RESUME_MS.
    let plan = engine.on_transport_closed(gen1, 2_000).unwrap();
    assert_eq!(
        plan,
        ReconnectPlan::ResumeWithin {
            generation: gen1,
            resume_expires_at_ms: 2_000 + RESUME_MS,
        }
    );
    assert!(matches!(engine.phase(), SessionPhase::Detached { .. }));

    // Queue a 3rd request while detached (wire_id is None until resumed).
    assert_eq!(
        engine
            .send_request(
                gen1,
                30,
                "terminals.input",
                json!({ "data": "\r" }),
                None,
                2_500
            )
            .unwrap(),
        None
    );

    // Reconnect within resume window -> same generation, hello carries resume token & received=2.
    let resumed_gen = engine.begin_connect(false, 3_000).unwrap();
    assert_eq!(resumed_gen, gen1);
    let resume_out = engine.drain_outbound();
    assert_eq!(resume_out.len(), 1);
    let ChannelFrame::Json(ref resume_hello) = resume_out[0].frame else {
        panic!("expected resume hello");
    };
    assert_eq!(
        resume_hello["resume"],
        json!({ "token": "tok_resume_1", "received": 2 })
    );

    // Host welcomes with resumed.request = 1 -> wire 1 stays pending (not resent),
    // wire 2 and queued 30 are sent under wire IDs 3 and 4!
    let mut resumed_welcome = welcome_fixture();
    resumed_welcome["resume"] = json!("tok_resume_2");
    resumed_welcome["resumed"] = json!({ "request": 1 });
    engine
        .on_frame(gen1, ChannelFrame::Json(resumed_welcome), 3_050)
        .unwrap();
    let replay_out = engine.drain_outbound();
    assert_eq!(replay_out.len(), 2);
    assert_eq!(
        replay_out[0].frame,
        ChannelFrame::Json(json!({
            "type": "request",
            "id": 3,
            "method": "terminals.input",
            "params": { "data": "ls" }
        }))
    );
    assert_eq!(
        replay_out[1].frame,
        ChannelFrame::Json(json!({
            "type": "request",
            "id": 4,
            "method": "terminals.input",
            "params": { "data": "\r" }
        }))
    );
    assert!(engine.drain_events().iter().any(|e| matches!(
        e,
        SessionEvent::Welcomed { generation, resumed: true, .. } if *generation == gen1
    )));

    // Standby promote skips stray pre-welcome frames like `{ type: "standby" }`.
    let promote_gen = engine.begin_standby_promote(gen1, true, 4_000).unwrap();
    assert_eq!(promote_gen, gen1);
    assert_eq!(
        engine.drain_outbound()[0].frame,
        ChannelFrame::Json(json!({ "type": "standby.promote", "received": 2 }))
    );
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({ "type": "standby" })),
            4_010,
        )
        .unwrap();
    assert!(engine.drain_events().is_empty());
    let mut promoted_welcome = welcome_fixture();
    promoted_welcome["resume"] = json!("tok_resume_3");
    promoted_welcome["resumed"] = json!({ "request": 4 });
    engine
        .on_frame(gen1, ChannelFrame::Json(promoted_welcome), 4_020)
        .unwrap();
    assert!(engine.is_online());
    let _ = engine.drain_events();
    let _ = engine.drain_outbound();

    // Drop again and let resume window expire -> SessionLost + Resync, generation bumps,
    // stale generation rejected, next connect omits expired resume token.
    let _ = engine.on_transport_closed(gen1, 5_000).unwrap();
    engine.poll(5_000 + RESUME_MS);
    let expiry_events = engine.drain_events();
    assert!(expiry_events.contains(&SessionEvent::SessionLost { generation: gen1 }));
    assert!(expiry_events.contains(&SessionEvent::Resync { generation: gen1 }));
    assert!(matches!(
        engine.on_frame(gen1, ChannelFrame::Json(welcome_fixture()), 70_000),
        Err(SessionError::StaleGeneration { actual, .. }) if actual == gen1
    ));

    let gen2 = engine.begin_connect(false, 70_000).unwrap();
    assert!(gen2 > gen1);
    let fresh_out = engine.drain_outbound();
    let ChannelFrame::Json(ref fresh_hello) = fresh_out[0].frame else {
        panic!("expected fresh hello");
    };
    assert!(fresh_hello.get("resume").is_none());

    // Closing reasons map to exact reconnect plans.
    for (reason, expected_plan) in [
        (
            ClosingReason::Removed,
            ReconnectPlan::Stopped {
                reason: ClosingReason::Removed,
            },
        ),
        (
            ClosingReason::OtherAccount,
            ReconnectPlan::RetryAfter {
                reason: ClosingReason::OtherAccount,
                delay_ms: TURNED_AWAY_MS,
            },
        ),
        (
            ClosingReason::UpdateHost,
            ReconnectPlan::RetryAfter {
                reason: ClosingReason::UpdateHost,
                delay_ms: MAX_RETRY_MS,
            },
        ),
    ] {
        let mut e = HostSessionEngine::new(desktop_config());
        let g = e.begin_connect(false, 0).unwrap();
        e.on_frame(
            g,
            ChannelFrame::Json(json!({ "type": "closing", "reason": reason.as_str() })),
            10,
        )
        .unwrap();
        assert_eq!(e.on_transport_closed(g, 20).unwrap(), expected_plan);
    }

    // Welcome timeout emits CloseTransport and bumps generation.
    let mut timeout_eng = HostSessionEngine::new(desktop_config());
    let gt = timeout_eng.begin_connect(false, 100).unwrap();
    timeout_eng.poll(100 + WELCOME_TIMEOUT_MS);
    assert!(
        timeout_eng
            .drain_events()
            .contains(&SessionEvent::CloseTransport { generation: gt })
    );
    assert!(timeout_eng.generation() > gt);
}

#[test]
fn relay_messages_control_events_pace_and_p2p_signaling() {
    let mut engine = HostSessionEngine::new(desktop_config());
    let gen1 = engine.begin_connect(true, 0).unwrap();
    let _ = engine.drain_outbound();
    engine
        .on_frame(gen1, ChannelFrame::Json(welcome_fixture()), 10)
        .unwrap();
    let _ = engine.drain_events();

    // Pace clamping and deduplication.
    assert!(engine.send_pace(gen1, 99_999).unwrap());
    assert!(!engine.send_pace(gen1, MAX_PACE_MS).unwrap());
    assert_eq!(
        engine.drain_outbound()[0].frame,
        ChannelFrame::Json(json!({ "type": "pace", "ms": MAX_PACE_MS }))
    );

    // Relay moved to null (no relay) and to another relay.
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({ "type": "relay", "relay": null })),
            20,
        )
        .unwrap();
    assert!(engine.drain_events().contains(&SessionEvent::RelayMoved {
        generation: gen1,
        relay: None,
    }));

    // relay.regions accepted when host advertised relay-regions.
    let signed_list = SignedRegionList {
        key: "r1".to_string(),
        payload: "eyJ2IjoxfQ".to_string(),
        signature: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_string(),
    };
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({
                "type": "relay.regions",
                "list": &signed_list,
                "regions": [{ "id": "sg-1", "rtt": 25 }, { "id": "us-1", "rtt": null }]
            })),
            30,
        )
        .unwrap();
    assert!(engine.drain_events().iter().any(|e| matches!(
        e,
        SessionEvent::RelayRegions { message, .. } if message.regions.len() == 2
    )));

    // relay.own accepts valid self-hosted relay and rejects origins trusted under main relay.
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({
                "type": "relay.own",
                "own": { "url": "https://own.example.com", "pin": VALID_PIN, "rtt": 12 },
                "groups": ["official"],
                "policy": { "mode": "priority", "order": ["own:https://own.example.com", "official"] }
            })),
            40,
        )
        .unwrap();
    assert!(engine.drain_events().iter().any(|e| matches!(
        e,
        SessionEvent::RelayOwn { message, .. }
        if message.own.as_ref().is_some_and(|o| o.url == "https://own.example.com")
            && message.groups == Some(vec![RelayGroup::Official])
    )));
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({
                "type": "relay.own",
                "own": { "url": "https://sg.kettu.sh", "rtt": 10 }
            })),
            45,
        )
        .unwrap();
    assert!(engine.drain_events().is_empty());

    // Outbound relay.prefer.
    engine
        .send_relay_prefer(
            gen1,
            &RelayPreferMessage {
                regions: vec!["sg-1".to_string()],
                list: signed_list,
            },
        )
        .unwrap();
    assert_eq!(
        engine.drain_outbound()[0].frame,
        ChannelFrame::Json(json!({
            "type": "relay.prefer",
            "regions": ["sg-1"],
            "list": {
                "key": "r1",
                "payload": "eyJ2IjoxfQ",
                "signature": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
            }
        }))
    );

    // Addresses, rename, terminal access, terminals.restarted, P2P signaling.
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({
                "type": "addresses",
                "addresses": [{ "host": "10.0.0.5", "port": 9443 }, { "host": "bad host", "port": 0 }]
            })),
            50,
        )
        .unwrap();
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({ "type": "terminal", "allowed": false })),
            51,
        )
        .unwrap();
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({ "type": "terminals.restarted", "ids": ["t1", "t2"] })),
            52,
        )
        .unwrap();
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({
                "type": "p2p.answer",
                "id": "offer_1",
                "sdp": "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n"
            })),
            53,
        )
        .unwrap();
    // P2P answer with audio media section must be dropped.
    engine
        .on_frame(
            gen1,
            ChannelFrame::Json(json!({
                "type": "p2p.answer",
                "id": "offer_bad",
                "sdp": "v=0\r\nm=audio 9 RTP/AVP 0\r\n"
            })),
            54,
        )
        .unwrap();
    let evs = engine.drain_events();
    assert!(evs.iter().any(|e| matches!(
        e,
        SessionEvent::AddressesUpdated { addresses, .. } if addresses.len() == 1
    )));
    assert!(evs.contains(&SessionEvent::TerminalAccessChanged {
        generation: gen1,
        allowed: false,
    }));
    assert!(evs.contains(&SessionEvent::TerminalsRestarted {
        generation: gen1,
        ids: vec!["t1".to_string(), "t2".to_string()],
    }));
    assert!(evs.iter().any(|e| matches!(
        e,
        SessionEvent::P2pSignal { signal: P2pSignal::Answer { id, .. }, .. } if id == "offer_1"
    )));
    assert!(!evs.iter().any(|e| matches!(
        e,
        SessionEvent::P2pSignal { signal: P2pSignal::Answer { id, .. }, .. } if id == "offer_bad"
    )));
}

#[test]
fn data_lane_coordination_flow_control_draining_and_generation_cleanup() {
    let mut engine = HostSessionEngine::new(desktop_config());
    let gen1 = engine.begin_connect(false, 0).unwrap();
    let _ = engine.drain_outbound();
    engine
        .on_frame(gen1, ChannelFrame::Json(welcome_fixture()), 10)
        .unwrap();
    let _ = engine.drain_events();

    let (lane_id, data_hello) = engine
        .open_data_lane(gen1, DataLaneRelayPolicy::NoMain, false, 20)
        .unwrap();
    assert_eq!(data_hello["type"], "hello");
    assert_eq!(data_hello["role"], "data");
    assert_eq!(engine.active_data_lane_count(), 1);
    let _ = engine.drain_data_lane_outbound(lane_id);

    // Welcome on data lane activates it.
    engine
        .on_data_lane_frame(gen1, lane_id, ChannelFrame::Json(welcome_fixture()), 30)
        .unwrap();
    assert!(engine.drain_events().iter().any(|e| matches!(
        e,
        SessionEvent::DataLane(DataLaneEvent::Welcomed { lane_id: id, generation, .. })
        if *id == lane_id && *generation == gen1
    )));

    // Open a core:file-transfer stream with metadata; odd stream ID 1 assigned.
    let mut meta = Map::new();
    meta.insert("op".to_string(), json!("pull-file"));
    meta.insert("path".to_string(), json!("notes.md"));
    let stream_id = engine
        .data_lane_mut(lane_id)
        .unwrap()
        .open_stream(
            LaneTarget::Core {
                service: CoreLaneService::FileTransfer,
            },
            Some(meta),
            Some(1024),
        )
        .unwrap();
    assert_eq!(stream_id, 1);

    // Invalid plugin target and oversized meta are rejected.
    assert_eq!(
        engine.data_lane_mut(lane_id).unwrap().open_stream(
            LaneTarget::Plugin {
                plugin_id: "../escape".to_string(),
                channel: "ch".to_string(),
            },
            None,
            None,
        ),
        Err(DataLaneError::InvalidTarget)
    );
    let mut huge_meta = Map::new();
    huge_meta.insert("blob".to_string(), json!("a".repeat(MAX_LANE_META_BYTES)));
    assert_eq!(
        engine.data_lane_mut(lane_id).unwrap().open_stream(
            LaneTarget::Core {
                service: CoreLaneService::Inbox,
            },
            Some(huge_meta),
            None,
        ),
        Err(DataLaneError::MetaTooLarge)
    );

    let open_out = engine.drain_data_lane_outbound(lane_id);
    assert_eq!(open_out.len(), 1);
    let ChannelFrame::Json(ref open_json) = open_out[0].frame else {
        panic!("expected lane.open JSON");
    };
    assert!(matches!(
        parse_data_lane_message(open_json),
        Some(DataLaneControlMessage::Open {
            stream: 1,
            target: LaneTarget::Core {
                service: CoreLaneService::FileTransfer
            },
            init_window: 1024,
            ..
        })
    ));

    // Peer acknowledges with 100_000 bytes send credit -> large write chunks at BYTES_PER_FRAME.
    engine
        .on_data_lane_frame(
            gen1,
            lane_id,
            ChannelFrame::Json(json!({
                "type": "lane.ack",
                "stream": 1,
                "ok": true,
                "initWindow": 100_000
            })),
            40,
        )
        .unwrap();
    let _ = engine.drain_events();
    let payload = vec![0xABu8; BYTES_PER_FRAME + 10];
    engine
        .data_lane_mut(lane_id)
        .unwrap()
        .send_bytes(1, &payload)
        .unwrap();
    let chunks = engine.drain_data_lane_outbound(lane_id);
    assert_eq!(chunks.len(), 2);
    assert_eq!(
        engine.data_lane(lane_id).unwrap().send_credit(1),
        Some(100_000 - payload.len() as u32)
    );

    // Writing past remaining send credit fails cleanly without dropping frames.
    assert!(matches!(
        engine
            .data_lane_mut(lane_id)
            .unwrap()
            .send_bytes(1, &vec![0u8; 50_000]),
        Err(DataLaneError::InsufficientSendCredit { .. })
    ));

    // Inbound bytes + consume_bytes at >= 25% of receive_window (256 of 1024) emits lane.credit.
    engine
        .on_data_lane_frame(
            gen1,
            lane_id,
            ChannelFrame::Bytes {
                stream: 1,
                data: vec![1u8; 256],
            },
            50,
        )
        .unwrap();
    let _ = engine.drain_events();
    let granted = engine
        .data_lane_mut(lane_id)
        .unwrap()
        .consume_bytes(1, 256)
        .unwrap();
    assert_eq!(granted, 256);
    assert_eq!(
        engine.drain_data_lane_outbound(lane_id)[0].frame,
        ChannelFrame::Json(json!({
            "type": "lane.credit",
            "stream": 1,
            "addBytes": 256
        }))
    );

    // Draining lane refuses new streams and stays open while stream 1 is active,
    // then closes immediately when stream 1 completes both directions.
    engine.mark_data_lane_draining(lane_id, true);
    assert_eq!(
        engine.data_lane_mut(lane_id).unwrap().open_stream(
            LaneTarget::Core {
                service: CoreLaneService::Sync,
            },
            None,
            Some(DEFAULT_STREAM_WINDOW_BYTES),
        ),
        Err(DataLaneError::Draining)
    );
    engine
        .data_lane_mut(lane_id)
        .unwrap()
        .end_stream(1, 60)
        .unwrap();
    engine
        .on_data_lane_frame(
            gen1,
            lane_id,
            ChannelFrame::Json(json!({ "type": "stream.end", "stream": 1 })),
            65,
        )
        .unwrap();
    assert_eq!(engine.active_data_lane_count(), 0);
    assert!(engine.drain_events().iter().any(|e| matches!(
        e,
        SessionEvent::DataLane(DataLaneEvent::Closed { lane_id: id, .. }) if *id == lane_id
    )));

    // Open a second lane and verify control-session disconnect closes it automatically,
    // and also verify idle timeout when not disconnected.
    let (lane2, _) = engine
        .open_data_lane(gen1, DataLaneRelayPolicy::Any, false, 100)
        .unwrap();
    engine
        .on_data_lane_frame(gen1, lane2, ChannelFrame::Json(welcome_fixture()), 110)
        .unwrap();
    let _ = engine.drain_events();
    engine.poll(110 + DATA_LANE_IDLE_MS);
    assert_eq!(engine.active_data_lane_count(), 0);
    assert!(engine.drain_events().iter().any(|e| matches!(
        e,
        SessionEvent::DataLane(DataLaneEvent::Closed { lane_id: id, .. }) if *id == lane2
    )));

    // Open a third lane, then explicitly disconnect control session -> lane closes too.
    let (lane3, _) = engine
        .open_data_lane(gen1, DataLaneRelayPolicy::Any, false, 70_000)
        .unwrap();
    engine
        .on_data_lane_frame(gen1, lane3, ChannelFrame::Json(welcome_fixture()), 70_010)
        .unwrap();
    let _ = engine.drain_events();
    engine.disconnect();
    assert_eq!(engine.active_data_lane_count(), 0);
    assert!(engine.drain_events().iter().any(|e| matches!(
        e,
        SessionEvent::DataLane(DataLaneEvent::Closed { lane_id: id, generation, .. })
        if *id == lane3 && *generation == gen1
    )));
    assert_eq!(engine.phase(), SessionPhase::Disconnected);

    // Relay policy strictness check.
    assert_eq!(
        DataLaneRelayPolicy::NoMain.stricter(DataLaneRelayPolicy::NoCommunity),
        DataLaneRelayPolicy::NoCommunity
    );
    assert_eq!(
        DataLaneRelayPolicy::NoOfficial.stricter(DataLaneRelayPolicy::Any),
        DataLaneRelayPolicy::NoOfficial
    );
    let _ = KeepaliveTimings::HOST;
    let _ = PortError::unavailable("ok");
}

#[test]
fn upload_streams_before_rpc_only_on_the_authorized_online_generation() {
    let mut engine = HostSessionEngine::new(desktop_config());
    let generation = engine.begin_connect(false, 0).unwrap();
    let _ = engine.drain_outbound();
    let send = |engine: &mut HostSessionEngine, generation, stream, source: Value| {
        engine.send_request_with_upload(
            generation,
            10,
            "files.upload".into(),
            json!({"projectPath":"/repo","path":"a","source":source}),
            Some((stream, vec![42; BYTES_PER_FRAME + 1])),
            None,
            20,
        )
    };
    assert!(send(&mut engine, generation, 1, json!({})).is_err());
    engine
        .on_frame(generation, ChannelFrame::Json(welcome_fixture()), 10)
        .unwrap();
    let _ = engine.drain_outbound();
    assert!(send(&mut engine, generation + 1, 1, json!({})).is_err());
    assert!(send(&mut engine, generation, 2, json!({})).is_err());
    assert!(send(&mut engine, generation, 1, json!({"grantId":"g"})).is_err());
    assert!(engine.drain_outbound().is_empty());
    let id = send(&mut engine, generation, 3, json!({}))
        .unwrap()
        .unwrap();
    assert!(send(&mut engine, generation, 5, json!({})).is_err());
    let frames = engine.drain_outbound();
    assert_eq!(frames.len(), 5);
    assert_eq!(
        frames[0].frame,
        ChannelFrame::Json(json!({"type":"stream.open","stream":3,"size":BYTES_PER_FRAME+1}))
    );
    assert!(
        matches!(&frames[1].frame,ChannelFrame::Bytes{stream:3,data} if data.len()==BYTES_PER_FRAME)
    );
    assert_eq!(
        frames[2].frame,
        ChannelFrame::Bytes {
            stream: 3,
            data: vec![42]
        }
    );
    assert_eq!(
        frames[3].frame,
        ChannelFrame::Json(json!({"type":"stream.end","stream":3}))
    );
    let ChannelFrame::Json(req) = &frames[4].frame else {
        panic!("missing request")
    };
    assert_eq!(req["id"], id);
    assert_eq!(req["params"]["source"], json!({"bytes":{"$stream":3}}));
}
