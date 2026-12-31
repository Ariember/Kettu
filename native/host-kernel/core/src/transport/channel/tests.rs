use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::transport::codec::deflate_raw_bytes;
use crate::transport::framer::{FramerError, encode_stream_frame};

use super::noise::TransportSession;
use super::protocol::padded_size;
use super::*;

const NOISE_VECTORS_JSON: &str =
    include_str!("../../../../../../src/shared/remote/noise-vectors.json");

const FLAG_MORE: u8 = 0x80;
const KIND_JSON: u8 = 0;
const KIND_DEFLATED_JSON: u8 = 1;
const KIND_BYTES: u8 = 2;

#[derive(Debug, Deserialize)]
struct VectorFile {
    vectors: Vec<NoiseVector>,
}

#[derive(Debug, Deserialize)]
struct NoiseVector {
    protocol_name: String,
    init_prologue: String,
    #[serde(default)]
    init_psks: Vec<String>,
    init_static: String,
    init_remote_static: String,
    resp_prologue: String,
    #[serde(default)]
    resp_psks: Vec<String>,
    resp_static: String,
    messages: Vec<VectorMessage>,
}

#[derive(Debug, Deserialize)]
struct VectorMessage {
    payload: String,
    ciphertext: String,
}

fn from_hex(hex: &str) -> Vec<u8> {
    assert_eq!(hex.len() % 2, 0);
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16).expect("valid hex") as u8;
        let lo = (pair[1] as char).to_digit(16).expect("valid hex") as u8;
        out.push((hi << 4) | lo);
    }
    out
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn pattern_bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) & 0xff) as u8).collect()
}

fn flip_byte(bytes: &[u8], index: usize) -> Vec<u8> {
    let mut out = bytes.to_vec();
    out[index] ^= 1;
    out
}

fn connect_sessions(
    pattern: NoisePattern,
    prologue: &[u8],
) -> (
    TransportSession,
    TransportSession,
    StaticKeypair,
    StaticKeypair,
) {
    let device = StaticKeypair::generate().unwrap();
    let host = StaticKeypair::generate().unwrap();
    let psk = (pattern == NoisePattern::IkPsk1).then(|| Psk::new([7u8; PSK_LEN]));

    let mut init_cfg = match psk.as_ref() {
        Some(psk) => InitiatorConfig::pairing(&device, *host.public_key(), psk),
        None => InitiatorConfig::paired(&device, *host.public_key()),
    };
    init_cfg = init_cfg.with_prologue(prologue);

    let mut resp_cfg = match psk.as_ref() {
        Some(psk) => ResponderConfig::pairing(&host, psk),
        None => ResponderConfig::paired(&host),
    };
    resp_cfg = resp_cfg.with_prologue(prologue);

    let mut initiator = HandshakeInitiator::new(init_cfg).unwrap();
    let mut responder = HandshakeResponder::new(resp_cfg).unwrap();

    let msg1 = initiator.write_message_1(b"hello").unwrap();
    let received1 = responder
        .read_message_1(&msg1, |key| key == device.public_key())
        .unwrap();
    assert_eq!(received1.remote_static_key, *device.public_key());
    assert_eq!(received1.payload, b"hello");

    let (msg2, resp_session) = responder.write_message_2(b"welcome").unwrap();
    let (received2, init_session) = initiator.read_message_2(&msg2).unwrap();
    assert_eq!(received2, b"welcome");
    assert_eq!(init_session.handshake_hash(), resp_session.handshake_hash());
    assert_eq!(init_session.remote_static_key(), host.public_key());
    assert_eq!(resp_session.remote_static_key(), device.public_key());

    (init_session, resp_session, device, host)
}

fn connect_channels(config: ChannelConfig) -> (Channel, Channel) {
    let (init_session, resp_session, _, _) = connect_sessions(NoisePattern::Ik, DEFAULT_PROLOGUE);
    let init = Channel::new(init_session, config).unwrap();
    let resp = Channel::new(resp_session, ChannelConfig::default()).unwrap();
    (init, resp)
}

fn seal_raw_frame(
    session: &mut TransportSession,
    flags: u8,
    payload: &[u8],
    size_override: Option<usize>,
    length_override: Option<u16>,
) -> Vec<u8> {
    let frame_len = size_override.unwrap_or_else(|| padded_size(FRAME_HEADER_LEN + payload.len()));
    let mut frame = vec![0u8; frame_len];
    let declared_len = length_override.unwrap_or(payload.len() as u16);
    frame[0] = flags;
    let be = declared_len.to_be_bytes();
    frame[1] = be[0];
    frame[2] = be[1];
    frame[FRAME_HEADER_LEN..FRAME_HEADER_LEN + payload.len()].copy_from_slice(payload);
    session.encrypt(&frame).unwrap()
}

struct PipeState {
    buf: VecDeque<u8>,
    closed: bool,
}

#[derive(Clone)]
struct PipeShared {
    inner: Arc<(Mutex<PipeState>, Condvar)>,
}

struct PipeReader {
    shared: PipeShared,
}

struct PipeWriter {
    shared: PipeShared,
}

fn in_memory_pipe() -> (PipeReader, PipeWriter) {
    let shared = PipeShared {
        inner: Arc::new((
            Mutex::new(PipeState {
                buf: VecDeque::new(),
                closed: false,
            }),
            Condvar::new(),
        )),
    };
    (
        PipeReader {
            shared: shared.clone(),
        },
        PipeWriter { shared },
    )
}

impl Read for PipeReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let (lock, cv) = &*self.shared.inner;
        let mut state = lock.lock().unwrap();
        while state.buf.is_empty() && !state.closed {
            state = cv.wait(state).unwrap();
        }
        let mut read = 0;
        while read < out.len() {
            let Some(byte) = state.buf.pop_front() else {
                break;
            };
            out[read] = byte;
            read += 1;
        }
        Ok(read)
    }
}

impl Write for PipeWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let (lock, cv) = &*self.shared.inner;
        let mut state = lock.lock().unwrap();
        if state.closed {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
        }
        state.buf.extend(data);
        cv.notify_all();
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        let (lock, cv) = &*self.shared.inner;
        let mut state = lock.lock().unwrap();
        state.closed = true;
        cv.notify_all();
    }
}

#[test]
fn repo_noise_vectors_match_ik_and_ikpsk1_message_one_and_key_derivation() {
    let file: VectorFile = serde_json::from_str(NOISE_VECTORS_JSON).unwrap();
    assert_eq!(file.vectors.len(), 2);

    for vector in &file.vectors {
        let pattern = if vector.protocol_name.contains("psk1") {
            NoisePattern::IkPsk1
        } else {
            NoisePattern::Ik
        };
        assert_eq!(pattern.protocol_name(), vector.protocol_name);

        let init_static =
            StaticKeypair::from_private_slice(&from_hex(&vector.init_static)).unwrap();
        let resp_static =
            StaticKeypair::from_private_slice(&from_hex(&vector.resp_static)).unwrap();
        assert_eq!(
            to_hex(resp_static.public_key()),
            vector.init_remote_static,
            "derived responder public key must match vector init_remote_static"
        );

        let resp_prologue = from_hex(&vector.resp_prologue);
        assert_eq!(from_hex(&vector.init_prologue), resp_prologue);

        let psk = vector
            .resp_psks
            .first()
            .map(|hex| Psk::from_slice(&from_hex(hex)).unwrap());
        if pattern == NoisePattern::IkPsk1 {
            assert_eq!(vector.init_psks, vector.resp_psks);
            assert!(psk.is_some());
        } else {
            assert!(psk.is_none());
        }

        let msg1_ct = from_hex(&vector.messages[0].ciphertext);
        let msg1_expected_pt = from_hex(&vector.messages[0].payload);

        // Responder accepts the exact Cacophony vector message 1 and recovers initiator static key + payload.
        let mut resp_cfg = match psk.as_ref() {
            Some(psk) => ResponderConfig::pairing(&resp_static, psk),
            None => ResponderConfig::paired(&resp_static),
        };
        resp_cfg = resp_cfg.with_prologue(&resp_prologue);

        let mut responder = HandshakeResponder::new(resp_cfg).unwrap();
        let first = responder
            .read_message_1(&msg1_ct, |key| key == init_static.public_key())
            .unwrap();
        assert_eq!(first.remote_static_key, *init_static.public_key());
        assert_eq!(first.payload, msg1_expected_pt);

        // Refusing the authenticated static key fails closed with StaticKeyRefused.
        let mut refused_cfg = match psk.as_ref() {
            Some(psk) => ResponderConfig::pairing(&resp_static, psk),
            None => ResponderConfig::paired(&resp_static),
        };
        refused_cfg = refused_cfg.with_prologue(&resp_prologue);
        let mut refused = HandshakeResponder::new(refused_cfg).unwrap();
        assert_eq!(
            refused.read_message_1(&msg1_ct, |_| false),
            Err(ChannelError::StaticKeyRefused)
        );
        assert!(refused.remote_static_key().is_none());
        assert_eq!(
            refused.write_message_2(&[]).unwrap_err(),
            ChannelError::Protocol("Noise handshake is waiting to read a message")
        );

        // Wrong prologue fails decryption on the vector.
        let mut wrong_prologue_cfg = match psk.as_ref() {
            Some(psk) => ResponderConfig::pairing(&resp_static, psk),
            None => ResponderConfig::paired(&resp_static),
        };
        wrong_prologue_cfg = wrong_prologue_cfg.with_prologue(DEFAULT_PROLOGUE);
        let mut wrong_prologue = HandshakeResponder::new(wrong_prologue_cfg).unwrap();
        assert_eq!(
            wrong_prologue.read_message_1(&msg1_ct, |_| true),
            Err(ChannelError::HandshakeFailed)
        );

        // Corrupted ciphertext byte fails decryption.
        let mut tampered_cfg = match psk.as_ref() {
            Some(psk) => ResponderConfig::pairing(&resp_static, psk),
            None => ResponderConfig::paired(&resp_static),
        };
        tampered_cfg = tampered_cfg.with_prologue(&resp_prologue);
        let mut tampered = HandshakeResponder::new(tampered_cfg).unwrap();
        let bad_ct = flip_byte(&msg1_ct, msg1_ct.len() - 1);
        assert_eq!(
            tampered.read_message_1(&bad_ct, |_| true),
            Err(ChannelError::HandshakeFailed)
        );
    }
}

#[test]
fn handshake_supports_ik_ikpsk1_and_discovery_prologue_and_rejects_mismatches() {
    for (pattern, prologue) in [
        (NoisePattern::Ik, DEFAULT_PROLOGUE),
        (NoisePattern::IkPsk1, DEFAULT_PROLOGUE),
        (NoisePattern::Ik, DISCOVER_PROLOGUE),
    ] {
        let (mut init, mut resp, _, _) = connect_sessions(pattern, prologue);
        assert!(init.is_initiator());
        assert!(!resp.is_initiator());
        let up = init.encrypt(b"up").unwrap();
        assert_eq!(resp.decrypt(&up).unwrap(), b"up");
        let down = resp.encrypt(b"down").unwrap();
        assert_eq!(init.decrypt(&down).unwrap(), b"down");
    }

    // Mismatched prologue fails.
    let device = StaticKeypair::generate().unwrap();
    let host = StaticKeypair::generate().unwrap();
    let mut init = HandshakeInitiator::new(
        InitiatorConfig::paired(&device, *host.public_key()).with_prologue(b"kettu-channel/2"),
    )
    .unwrap();
    let mut resp = HandshakeResponder::new(ResponderConfig::paired(&host)).unwrap();
    let msg1 = init.write_message_1(&[]).unwrap();
    assert_eq!(
        resp.read_message_1(&msg1, |_| true),
        Err(ChannelError::HandshakeFailed)
    );

    // Wrong PSK fails IKpsk1.
    let psk_a = Psk::new([7u8; PSK_LEN]);
    let psk_b = Psk::new([8u8; PSK_LEN]);
    let mut init = HandshakeInitiator::new(InitiatorConfig::pairing(
        &device,
        *host.public_key(),
        &psk_a,
    ))
    .unwrap();
    let mut resp = HandshakeResponder::new(ResponderConfig::pairing(&host, &psk_b)).unwrap();
    let msg1 = init.write_message_1(b"pair").unwrap();
    assert_eq!(
        resp.read_message_1(&msg1, |_| true),
        Err(ChannelError::HandshakeFailed)
    );

    // Low-order all-zero ephemeral key fails.
    let mut init =
        HandshakeInitiator::new(InitiatorConfig::paired(&device, *host.public_key())).unwrap();
    let mut resp = HandshakeResponder::new(ResponderConfig::paired(&host)).unwrap();
    let mut msg1 = init.write_message_1(&[]).unwrap();
    msg1[..KEY_LEN].fill(0);
    assert_eq!(
        resp.read_message_1(&msg1, |_| true),
        Err(ChannelError::HandshakeFailed)
    );

    // Config validation rejects mismatched PSK presence.
    let bad_ik = InitiatorConfig {
        pattern: NoisePattern::Ik,
        static_key: &device,
        remote_static_key: *host.public_key(),
        psk: Some(&psk_a),
        prologue: DEFAULT_PROLOGUE,
    };
    assert!(matches!(
        HandshakeInitiator::new(bad_ik),
        Err(ChannelError::InvalidConfig(_))
    ));
    let bad_psk = ResponderConfig {
        pattern: NoisePattern::IkPsk1,
        static_key: &host,
        psk: None,
        prologue: DEFAULT_PROLOGUE,
    };
    assert!(matches!(
        HandshakeResponder::new(bad_psk),
        Err(ChannelError::InvalidConfig(_))
    ));
}

#[test]
fn channel_pads_frames_to_exact_power_of_two_buckets_up_to_max_frame() {
    let sizes = [
        256,
        512,
        1024,
        2048,
        4096,
        8192,
        16384,
        32768,
        MAX_FRAME_PLAINTEXT,
    ];
    let (mut device, mut host) = connect_channels(ChannelConfig::default());

    let mut expected_cipher_lens = Vec::new();
    let mut sent_frames = Vec::new();
    for (idx, &size) in sizes.iter().enumerate() {
        let exact = ChannelMessage::Bytes {
            stream: 1,
            data: pattern_bytes(size - FRAME_HEADER_LEN - STREAM_ID_LEN),
        };
        let frames = device.send_to_vec(&exact).unwrap();
        assert_eq!(frames.len(), 1);
        expected_cipher_lens.push(size + TAG_LEN);
        sent_frames.extend(frames);

        if size < MAX_FRAME_PLAINTEXT {
            let spill = ChannelMessage::Bytes {
                stream: 1,
                data: pattern_bytes(size - FRAME_HEADER_LEN - STREAM_ID_LEN + 1),
            };
            let frames = device.send_to_vec(&spill).unwrap();
            assert_eq!(frames.len(), 1);
            expected_cipher_lens.push(sizes[idx + 1] + TAG_LEN);
            sent_frames.extend(frames);
        }
    }

    let actual_cipher_lens: Vec<usize> = sent_frames.iter().map(Vec::len).collect();
    assert_eq!(actual_cipher_lens, expected_cipher_lens);

    let mut received = 0;
    for frame in &sent_frames {
        let msg = host.receive_frame(frame).unwrap();
        assert!(msg.is_some());
        received += 1;
    }
    assert_eq!(received, expected_cipher_lens.len());
}

#[test]
fn channel_fragments_at_exact_limit_and_enforces_32_mib_bounds() {
    let (mut device, mut host) = connect_channels(ChannelConfig::default());

    let fit = ChannelMessage::Bytes {
        stream: 2,
        data: pattern_bytes(BYTES_PER_FRAME),
    };
    let split = ChannelMessage::Bytes {
        stream: 2,
        data: pattern_bytes(BYTES_PER_FRAME + 1),
    };
    let fit_frames = device.send_to_vec(&fit).unwrap();
    let split_frames = device.send_to_vec(&split).unwrap();
    assert_eq!(fit_frames.len(), 1);
    assert_eq!(fit_frames[0].len(), MAX_NOISE_MESSAGE);
    assert_eq!(split_frames.len(), 2);
    assert_eq!(split_frames[0].len(), MAX_NOISE_MESSAGE);
    assert_eq!(split_frames[1].len(), MIN_FRAME_PLAINTEXT + TAG_LEN);

    assert_eq!(host.receive_frame(&fit_frames[0]).unwrap(), Some(fit));
    assert_eq!(host.receive_frame(&split_frames[0]).unwrap(), None);
    assert!(host.has_partial_message());
    assert_eq!(host.receive_frame(&split_frames[1]).unwrap(), Some(split));
    assert!(!host.has_partial_message());

    // Multi-frame 200 KiB payload reassembles cleanly.
    let large = ChannelMessage::Bytes {
        stream: 3,
        data: pattern_bytes(200_000),
    };
    let large_frames = device.send_to_vec(&large).unwrap();
    assert_eq!(large_frames.len(), 4);
    let mut got = None;
    for (idx, frame) in large_frames.iter().enumerate() {
        let res = host.receive_frame(frame).unwrap();
        if idx + 1 < large_frames.len() {
            assert!(res.is_none());
        } else {
            got = res;
        }
    }
    assert_eq!(got, Some(large));

    // Oversized send fails without closing the channel.
    let too_large = ChannelMessage::Bytes {
        stream: 4,
        data: vec![0u8; MAX_MESSAGE_BYTES - STREAM_ID_LEN + 1],
    };
    assert_eq!(
        device.send_to_vec(&too_large),
        Err(ChannelError::MessageTooLarge)
    );
    assert!(!device.is_closed());

    // Channel still works after rejected oversized send.
    let ping = ChannelMessage::Json(json!({ "type": "still-open" }));
    let frames = device.send_to_vec(&ping).unwrap();
    assert_eq!(host.receive_frame(&frames[0]).unwrap(), Some(ping));

    // Peer sending fragments exceeding 32 MiB fails receiver closed.
    let (mut raw_sender, resp_session, _, _) = connect_sessions(NoisePattern::Ik, DEFAULT_PROLOGUE);
    let mut receiver = Channel::new(resp_session, ChannelConfig::default()).unwrap();
    let full_chunk = vec![0x5au8; MAX_FRAME_PAYLOAD];
    let frame_count = (MAX_MESSAGE_BYTES / MAX_FRAME_PAYLOAD) + 2;
    let mut failed = None;
    for _ in 0..frame_count {
        let sealed = seal_raw_frame(
            &mut raw_sender,
            KIND_BYTES | FLAG_MORE,
            &full_chunk,
            None,
            None,
        );
        if let Err(err) = receiver.receive_frame(&sealed) {
            failed = Some(err);
            break;
        }
    }
    assert_eq!(failed, Some(ChannelError::MessageTooLarge));
    assert!(receiver.is_closed());
}

#[test]
fn channel_compresses_json_over_1_kib_and_stops_inflate_bombs() {
    let (mut device, mut host) = connect_channels(ChannelConfig::default());

    let under = ChannelMessage::Json(Value::String("x".repeat(1022)));
    let over = ChannelMessage::Json(Value::String("x".repeat(1023)));
    assert_eq!(
        serde_json::to_vec(&Value::String("x".repeat(1022)))
            .unwrap()
            .len(),
        1024
    );
    assert_eq!(
        serde_json::to_vec(&Value::String("x".repeat(1023)))
            .unwrap()
            .len(),
        1025
    );

    let under_frames = device.send_to_vec(&under).unwrap();
    let over_frames = device.send_to_vec(&over).unwrap();
    // Uncompressed 1024-byte JSON + 3-byte header = 1027 -> pads to 2048 (+16 tag).
    assert_eq!(under_frames[0].len(), 2048 + TAG_LEN);
    // Compressed 1025-byte repeating JSON shrinks well under 256 -> pads to 256 (+16 tag).
    assert_eq!(over_frames[0].len(), MIN_FRAME_PLAINTEXT + TAG_LEN);

    assert_eq!(host.receive_frame(&under_frames[0]).unwrap(), Some(under));
    assert_eq!(host.receive_frame(&over_frames[0]).unwrap(), Some(over));

    // Inflate bomb (> 32 MiB) fails closed without unbounded allocation.
    let (mut raw_sender, resp_session, _, _) = connect_sessions(NoisePattern::Ik, DEFAULT_PROLOGUE);
    let mut receiver = Channel::new(resp_session, ChannelConfig::default()).unwrap();
    let bomb_json = format!("\"{}\"", "a".repeat(MAX_MESSAGE_BYTES));
    let deflated = deflate_raw_bytes(bomb_json.as_bytes()).unwrap();
    assert!(deflated.len() < MAX_FRAME_PAYLOAD);
    let sealed = seal_raw_frame(&mut raw_sender, KIND_DEFLATED_JSON, &deflated, None, None);
    assert_eq!(
        receiver.receive_frame(&sealed),
        Err(ChannelError::InflateLimitExceeded)
    );
    assert!(receiver.is_closed());
}

#[test]
fn channel_rekeys_by_byte_count_time_interval_and_mid_fragmentation() {
    // Byte-count rekey matching channel.test.ts cadence (rekey_bytes = 1000 -> every 4th 256B frame).
    let (mut device, mut host) = connect_channels(ChannelConfig {
        rekey_bytes: 1000,
        ..ChannelConfig::default()
    });
    for i in 0..10 {
        let msg = ChannelMessage::Json(json!(i));
        let frames = device.send_to_vec(&msg).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(host.receive_frame(&frames[0]).unwrap(), Some(msg));
    }

    // Time-interval rekey (1 hour) using explicit Instant timestamps.
    let t0 = Instant::now();
    let (init_session, resp_session, _, _) = connect_sessions(NoisePattern::Ik, DEFAULT_PROLOGUE);
    let mut device = Channel::new_at(init_session, ChannelConfig::default(), t0).unwrap();
    let mut host = Channel::new_at(resp_session, ChannelConfig::default(), t0).unwrap();

    let mut all_frames = Vec::new();
    all_frames.extend(
        device
            .send_to_vec_at(&ChannelMessage::Json(json!(1)), t0)
            .unwrap(),
    );
    let t59 = t0 + Duration::from_secs(59 * 60);
    all_frames.extend(
        device
            .send_to_vec_at(&ChannelMessage::Json(json!(2)), t59)
            .unwrap(),
    );
    let t60 = t0 + Duration::from_secs(60 * 60);
    all_frames.extend(
        device
            .send_to_vec_at(&ChannelMessage::Json(json!(3)), t60)
            .unwrap(),
    );
    all_frames.extend(
        device
            .send_to_vec_at(&ChannelMessage::Json(json!(4)), t60)
            .unwrap(),
    );

    let mut decoded = Vec::new();
    for frame in &all_frames {
        decoded.push(host.receive_frame(frame).unwrap().unwrap());
    }
    assert_eq!(
        decoded,
        vec![
            ChannelMessage::Json(json!(1)),
            ChannelMessage::Json(json!(2)),
            ChannelMessage::Json(json!(3)),
            ChannelMessage::Json(json!(4)),
        ]
    );

    // Mid-fragmentation rekey across multiple 65519-byte frames.
    let (mut device, mut host) = connect_channels(ChannelConfig {
        rekey_bytes: 70_000,
        ..ChannelConfig::default()
    });
    let big = ChannelMessage::Bytes {
        stream: 99,
        data: pattern_bytes(250_000),
    };
    let frames = device.send_to_vec(&big).unwrap();
    assert!(frames.len() >= 4);
    let mut got = None;
    for frame in &frames {
        if let Some(msg) = host.receive_frame(frame).unwrap() {
            got = Some(msg);
        }
    }
    assert_eq!(got, Some(big));

    // Subsequent message after mid-fragmentation rekey still decrypts cleanly.
    let after = ChannelMessage::Json(json!({ "ok": true }));
    let frames = device.send_to_vec(&after).unwrap();
    assert_eq!(host.receive_frame(&frames[0]).unwrap(), Some(after));
}

#[test]
fn channel_rejects_protocol_violations_and_fails_closed() {
    // Unknown flags.
    for bad_flags in [0b11u8, 0b100u8, FLAG_MORE | 0x20] {
        let (mut raw_sender, resp_session, _, _) =
            connect_sessions(NoisePattern::Ik, DEFAULT_PROLOGUE);
        let mut host = Channel::new(resp_session, ChannelConfig::default()).unwrap();
        let sealed = seal_raw_frame(&mut raw_sender, bad_flags, &[1, 2, 3, 4], None, None);
        assert_eq!(
            host.receive_frame(&sealed),
            Err(ChannelError::Protocol("Channel frame has unknown flags"))
        );
        assert!(host.is_closed());
    }

    // Length past frame boundary.
    {
        let (mut raw_sender, resp_session, _, _) =
            connect_sessions(NoisePattern::Ik, DEFAULT_PROLOGUE);
        let mut host = Channel::new(resp_session, ChannelConfig::default()).unwrap();
        let sealed = seal_raw_frame(&mut raw_sender, KIND_BYTES, &[0; 8], Some(256), Some(254));
        assert_eq!(
            host.receive_frame(&sealed),
            Err(ChannelError::Protocol(
                "Channel frame length is past the frame"
            ))
        );
        assert!(host.is_closed());
    }

    // Non-zero padding byte.
    {
        let (mut raw_sender, resp_session, _, _) =
            connect_sessions(NoisePattern::Ik, DEFAULT_PROLOGUE);
        let mut host = Channel::new(resp_session, ChannelConfig::default()).unwrap();
        let mut frame = vec![0u8; 256];
        frame[..8].copy_from_slice(&[KIND_BYTES, 0, 5, 0, 0, 0, 1, 9]);
        frame[255] = 1;
        let sealed = raw_sender.encrypt(&frame).unwrap();
        assert_eq!(
            host.receive_frame(&sealed),
            Err(ChannelError::Protocol("Channel frame padding is not zero"))
        );
        assert!(host.is_closed());
    }

    // Changing message kind mid-fragmentation.
    {
        let (mut raw_sender, resp_session, _, _) =
            connect_sessions(NoisePattern::Ik, DEFAULT_PROLOGUE);
        let mut host = Channel::new(resp_session, ChannelConfig::default()).unwrap();
        let f1 = seal_raw_frame(&mut raw_sender, KIND_BYTES | FLAG_MORE, &[0; 8], None, None);
        let f2 = seal_raw_frame(&mut raw_sender, KIND_JSON, b"{}", None, None);
        assert_eq!(host.receive_frame(&f1).unwrap(), None);
        assert_eq!(
            host.receive_frame(&f2),
            Err(ChannelError::Protocol(
                "Channel message changes kind between frames"
            ))
        );
        assert!(host.is_closed());
    }

    // Decryption failure closes channel permanently and blocks further send/receive.
    {
        let (mut device, mut host) = connect_channels(ChannelConfig::default());
        let mut f1 = device.send_to_vec(&ChannelMessage::Json(json!(1))).unwrap();
        let f2 = device.send_to_vec(&ChannelMessage::Json(json!(2))).unwrap();
        f1[0][20] ^= 1;
        assert_eq!(host.receive_frame(&f1[0]), Err(ChannelError::DecryptFailed));
        assert!(host.is_closed());
        assert_eq!(host.receive_frame(&f2[0]), Err(ChannelError::DecryptFailed));
        assert_eq!(
            host.send_to_vec(&ChannelMessage::Json(json!(3))),
            Err(ChannelError::DecryptFailed)
        );
    }

    // Bytes message missing its 4-byte stream id fails closed.
    {
        let (mut raw_sender, resp_session, _, _) =
            connect_sessions(NoisePattern::Ik, DEFAULT_PROLOGUE);
        let mut host = Channel::new(resp_session, ChannelConfig::default()).unwrap();
        let sealed = seal_raw_frame(&mut raw_sender, KIND_BYTES, &[1, 2, 3], None, None);
        assert_eq!(
            host.receive_frame(&sealed),
            Err(ChannelError::Protocol(
                "Channel bytes message has no stream id"
            ))
        );
        assert!(host.is_closed());
    }

    // Replayed frame fails closed.
    {
        let (mut device, mut host) = connect_channels(ChannelConfig::default());
        let frames = device
            .send_to_vec(&ChannelMessage::Json(json!("once")))
            .unwrap();
        assert_eq!(
            host.receive_frame(&frames[0]).unwrap(),
            Some(ChannelMessage::Json(json!("once")))
        );
        assert_eq!(
            host.receive_frame(&frames[0]),
            Err(ChannelError::DecryptFailed)
        );
        assert!(host.is_closed());
    }

    // Skipped frame fails closed.
    {
        let (mut device, mut host) = connect_channels(ChannelConfig::default());
        let _first = device
            .send_to_vec(&ChannelMessage::Json(json!("first")))
            .unwrap();
        let second = device
            .send_to_vec(&ChannelMessage::Json(json!("second")))
            .unwrap();
        assert_eq!(
            host.receive_frame(&second[0]),
            Err(ChannelError::DecryptFailed)
        );
        assert!(host.is_closed());
    }

    // Unilateral rekey without setting the REKEY flag fails closed.
    {
        let (mut raw_sender, resp_session, _, _) =
            connect_sessions(NoisePattern::Ik, DEFAULT_PROLOGUE);
        let mut host = Channel::new(resp_session, ChannelConfig::default()).unwrap();
        raw_sender.rekey_outgoing();
        let sealed = seal_raw_frame(&mut raw_sender, KIND_JSON, b"1", None, None);
        assert_eq!(
            host.receive_frame(&sealed),
            Err(ChannelError::DecryptFailed)
        );
        assert!(host.is_closed());
    }

    // Explicit close rejects subsequent send/receive cleanly.
    {
        let (mut device, mut host) = connect_channels(ChannelConfig::default());
        let frames = device.send_to_vec(&ChannelMessage::Json(json!(1))).unwrap();
        host.close();
        assert!(host.is_closed());
        assert_eq!(host.receive_frame(&frames[0]), Err(ChannelError::Closed));
        assert_eq!(
            host.send_to_vec(&ChannelMessage::Json(json!(2))),
            Err(ChannelError::Closed)
        );
    }
}

#[test]
fn blocking_channel_rejects_refused_key_and_truncated_streams() {
    // Responder refusal writes no reply bytes.
    let device_key = StaticKeypair::generate().unwrap();
    let host_key = StaticKeypair::generate().unwrap();
    let mut initiator =
        HandshakeInitiator::new(InitiatorConfig::paired(&device_key, *host_key.public_key()))
            .unwrap();
    let msg1 = initiator.write_message_1(b"secret-payload").unwrap();
    let framed_msg1 = encode_stream_frame(&msg1).unwrap();
    let mut reply_sink = Vec::new();
    let res = BlockingChannel::accept_responder(
        io::Cursor::new(framed_msg1),
        &mut reply_sink,
        ResponderConfig::paired(&host_key),
        |_| false,
        b"never-sent",
        ChannelConfig::default(),
    );
    assert_eq!(res.unwrap_err(), ChannelError::StaticKeyRefused);
    assert!(reply_sink.is_empty());

    // Truncated 1-byte header yields UnexpectedEof.
    assert_eq!(
        read_framed_message(&mut io::Cursor::new(vec![0x01u8])),
        Err(ChannelError::UnexpectedEof)
    );
    // Truncated payload yields UnexpectedEof.
    assert_eq!(
        read_framed_message(&mut io::Cursor::new(vec![0x00u8, 0x10, 1, 2, 3])),
        Err(ChannelError::UnexpectedEof)
    );

    // EOF mid-fragmentation fails BlockingChannel::recv with UnexpectedEof.
    let (mut raw_sender, resp_session, _, _) = connect_sessions(NoisePattern::Ik, DEFAULT_PROLOGUE);
    let first_frag = seal_raw_frame(&mut raw_sender, KIND_BYTES | FLAG_MORE, &[0; 8], None, None);
    let wire = encode_stream_frame(&first_frag).unwrap();
    let mut chan = BlockingChannel::from_session(
        io::Cursor::new(wire),
        Vec::new(),
        resp_session,
        ChannelConfig::default(),
    )
    .unwrap();
    assert_eq!(chan.recv(), Err(ChannelError::UnexpectedEof));
    assert!(chan.is_closed());
    assert_eq!(chan.recv(), Err(ChannelError::UnexpectedEof));

    // Key/PSK validation errors.
    let other_key = StaticKeypair::generate().unwrap();
    assert!(matches!(
        StaticKeypair::from_raw_parts([0x11u8; KEY_LEN], *other_key.public_key()),
        Err(ChannelError::InvalidConfig(_))
    ));
    assert!(matches!(
        StaticKeypair::from_private_slice(&[0u8; 16]),
        Err(ChannelError::InvalidConfig(_))
    ));
    assert!(matches!(
        Psk::from_slice(&[0u8; 16]),
        Err(ChannelError::InvalidConfig(_))
    ));
}

#[test]
fn framed_channel_feed_handles_fragmented_chunks_callbacks_and_buffer_limits() {
    let (init_session, resp_session, _, _) = connect_sessions(NoisePattern::Ik, DEFAULT_PROLOGUE);
    let mut sender = FramedChannel::new(init_session, ChannelConfig::default()).unwrap();
    let mut receiver = FramedChannel::new(resp_session, ChannelConfig::default()).unwrap();

    let messages = vec![
        ChannelMessage::Json(json!({ "type": "hello", "v": 1 })),
        ChannelMessage::Bytes {
            stream: 0xffff_fffe,
            data: pattern_bytes(5),
        },
        ChannelMessage::Bytes {
            stream: 0,
            data: Vec::new(),
        },
        ChannelMessage::Json(json!({ "bulk": "z".repeat(4_096) })),
    ];

    let mut wire = Vec::new();
    for msg in &messages {
        wire.extend_from_slice(&sender.send_framed_bytes(msg).unwrap());
    }

    // Feed arbitrary odd-sized chunks (including 1-byte chunks).
    let mut received = Vec::new();
    let mut ends = Vec::new();
    for chunk in wire.chunks(7) {
        receiver
            .feed(chunk, |m| received.push(m), |e| ends.push(e.clone()))
            .unwrap();
    }
    assert_eq!(received, messages);
    assert!(ends.is_empty());
    assert!(!receiver.has_pending_input());

    // Stream framer buffer limit overflow fails closed and triggers on_end once.
    let (_, resp_session2, _, _) = connect_sessions(NoisePattern::Ik, DEFAULT_PROLOGUE);
    let mut small = FramedChannel::new(
        resp_session2,
        ChannelConfig {
            max_buffered_bytes: 16,
            ..ChannelConfig::default()
        },
    )
    .unwrap();
    let mut ends2 = Vec::new();
    let oversize_header = encode_stream_frame(&[0u8; 64]).unwrap();
    let err = small
        .feed(&oversize_header[..20], |_| {}, |e| ends2.push(e.clone()))
        .unwrap_err();
    assert_eq!(err, ChannelError::Framer(FramerError::BufferLimitExceeded));
    assert_eq!(
        ends2,
        vec![ChannelError::Framer(FramerError::BufferLimitExceeded)]
    );
    assert!(small.is_closed());
}

#[test]
fn blocking_channel_completes_ik_and_ikpsk1_exchanges_and_clean_eof() {
    for pattern in [NoisePattern::Ik, NoisePattern::IkPsk1] {
        let device_key = StaticKeypair::generate().unwrap();
        let host_key = StaticKeypair::generate().unwrap();
        let device_pub = *device_key.public_key();
        let host_pub = *host_key.public_key();
        let psk_bytes = [0x42u8; PSK_LEN];

        let (c2s_read, c2s_write) = in_memory_pipe();
        let (s2c_read, s2c_write) = in_memory_pipe();

        let server = thread::spawn(move || {
            let psk = (pattern == NoisePattern::IkPsk1).then(|| Psk::new(psk_bytes));
            let cfg = match psk.as_ref() {
                Some(psk) => ResponderConfig::pairing(&host_key, psk),
                None => ResponderConfig::paired(&host_key),
            };
            let (mut chan, outcome) = BlockingChannel::accept_responder(
                c2s_read,
                s2c_write,
                cfg,
                |key| *key == device_pub,
                b"server-handshake-meta",
                ChannelConfig {
                    rekey_bytes: 2048,
                    ..ChannelConfig::default()
                },
            )
            .unwrap();
            assert_eq!(outcome.remote_static_key, device_pub);
            assert_eq!(outcome.remote_payload, b"client-handshake-meta");

            let m1 = chan.recv().unwrap().unwrap();
            assert_eq!(m1, ChannelMessage::Json(json!({ "type": "hello", "n": 1 })));
            let m2 = chan.recv().unwrap().unwrap();
            assert_eq!(
                m2,
                ChannelMessage::Bytes {
                    stream: 7,
                    data: pattern_bytes(100_000),
                }
            );
            chan.send_json(&json!({ "type": "welcome", "ok": true }))
                .unwrap();
            chan.send_bytes(8, &pattern_bytes(4096)).unwrap();

            // Clean EOF once client drops writer.
            assert_eq!(chan.recv().unwrap(), None);
            assert!(chan.is_closed());
            outcome.handshake_hash
        });

        let psk = (pattern == NoisePattern::IkPsk1).then(|| Psk::new(psk_bytes));
        let cfg = match psk.as_ref() {
            Some(psk) => InitiatorConfig::pairing(&device_key, host_pub, psk),
            None => InitiatorConfig::paired(&device_key, host_pub),
        };
        let (mut client, outcome) = BlockingChannel::connect_initiator(
            s2c_read,
            c2s_write,
            cfg,
            b"client-handshake-meta",
            ChannelConfig {
                rekey_bytes: 2048,
                ..ChannelConfig::default()
            },
        )
        .unwrap();
        assert_eq!(outcome.remote_static_key, host_pub);
        assert_eq!(outcome.remote_payload, b"server-handshake-meta");

        client
            .send_json(&json!({ "type": "hello", "n": 1 }))
            .unwrap();
        client.send_bytes(7, &pattern_bytes(100_000)).unwrap();

        assert_eq!(
            client.recv().unwrap(),
            Some(ChannelMessage::Json(
                json!({ "type": "welcome", "ok": true })
            ))
        );
        assert_eq!(
            client.recv().unwrap(),
            Some(ChannelMessage::Bytes {
                stream: 8,
                data: pattern_bytes(4096),
            })
        );
        let client_hash = *client.handshake_hash();
        drop(client);

        let server_hash = server.join().unwrap();
        assert_eq!(client_hash, server_hash);
    }
}

#[test]
fn debug_formatting_never_leaks_private_keys_or_psks() {
    let priv_bytes = [0xabu8; KEY_LEN];
    let psk_bytes = [0xcdu8; PSK_LEN];
    let pair = StaticKeypair::from_private(priv_bytes).unwrap();
    let psk = Psk::new(psk_bytes);
    let init_cfg = InitiatorConfig::pairing(&pair, *pair.public_key(), &psk);
    let resp_cfg = ResponderConfig::pairing(&pair, &psk);
    let init = HandshakeInitiator::new(init_cfg).unwrap();
    let resp = HandshakeResponder::new(resp_cfg).unwrap();

    let combined = format!("{pair:?} {psk:?} {init:?} {resp:?}");
    assert!(!combined.contains("171")); // 0xab
    assert!(!combined.contains("205")); // 0xcd
    assert!(!combined.contains("abab"));
    assert!(!combined.contains("cdcd"));
}
