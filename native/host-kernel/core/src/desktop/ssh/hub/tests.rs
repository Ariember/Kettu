use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::desktop::ssh::channel::{
    ChannelError as SubprocessChannelError, ChannelTarget, ConnectMode, ConnectRequest,
    ConnectionInfo, DaemonBootstrap, DaemonHostInfo, ExitSummary, LoopbackTarget, RecvEvent,
    SshAuthMode, SshDevice, SshTarget, TransportKind, UnsupportedAuthKind,
};
use crate::desktop::ssh::tunnels::{
    LaneTarget as TunnelLaneTarget, OpenStreamOptions, RemoteTunnelsHub, TunnelVia,
    discover_remote_loopback_ports,
};
use crate::transport::channel::{
    ChannelConfig as NoiseChannelConfig, ChannelMessage, DEFAULT_MAX_BUFFERED_BYTES, FramedChannel,
    HandshakeResponder, ResponderConfig, StaticKeypair,
};
use crate::transport::framer::{StreamFramer, encode_stream_frame};
use crate::transport::session::{
    ClosingReason, DATA_LANE_FEATURE, KeepaliveTimings, PortErrorCode, SessionConfig,
};

use super::{
    ByteChannelDriver, HubError, HubEvent, HubIdentity, HubState, MAX_SAFE_GENERATION,
    ReconnectPolicy, SshHostHub, SshHostHubConfig, derive_host_id,
};

/// In-memory duplex byte pipe substituting only subprocess stdin/stdout I/O.
struct MemoryPipe {
    c2s: Mutex<PipeBuf>,
    c2s_cv: Condvar,
    s2c: Mutex<PipeBuf>,
    s2c_cv: Condvar,
}

struct PipeBuf {
    bytes: VecDeque<u8>,
    closed: bool,
}

impl MemoryPipe {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            c2s: Mutex::new(PipeBuf {
                bytes: VecDeque::new(),
                closed: false,
            }),
            c2s_cv: Condvar::new(),
            s2c: Mutex::new(PipeBuf {
                bytes: VecDeque::new(),
                closed: false,
            }),
            s2c_cv: Condvar::new(),
        })
    }

    fn client_send(&self, data: &[u8]) -> Result<(), SubprocessChannelError> {
        let mut guard = self.c2s.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return Err(SubprocessChannelError::BrokenPipe);
        }
        guard.bytes.extend(data);
        self.c2s_cv.notify_all();
        Ok(())
    }

    fn client_recv(&self, timeout: Duration) -> Result<RecvEvent, SubprocessChannelError> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.s2c.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if !guard.bytes.is_empty() {
                let out: Vec<u8> = guard.bytes.drain(..).collect();
                return Ok(RecvEvent::Data(out));
            }
            if guard.closed {
                return Ok(RecvEvent::Eof(ExitSummary {
                    code: Some(0),
                    problem: None,
                    detail: String::new(),
                }));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(RecvEvent::Timeout);
            }
            let (next, _) = self
                .s2c_cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next;
        }
    }

    fn server_send(&self, data: &[u8]) -> bool {
        let mut guard = self.s2c.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return false;
        }
        guard.bytes.extend(data);
        self.s2c_cv.notify_all();
        true
    }

    fn server_recv(&self, timeout: Duration) -> Option<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.c2s.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if !guard.bytes.is_empty() {
                return Some(guard.bytes.drain(..).collect());
            }
            if guard.closed {
                return None;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Some(Vec::new());
            }
            let (next, _) = self
                .c2s_cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next;
        }
    }

    fn close_both(&self) {
        {
            let mut guard = self.c2s.lock().unwrap_or_else(PoisonError::into_inner);
            guard.closed = true;
            self.c2s_cv.notify_all();
        }
        {
            let mut guard = self.s2c.lock().unwrap_or_else(PoisonError::into_inner);
            guard.closed = true;
            self.s2c_cv.notify_all();
        }
    }
}

type ServerHandler = Arc<dyn Fn(u64, ConnectRequest, Arc<MemoryPipe>) + Send + Sync + 'static>;

struct MockDriverState {
    next_gen: u64,
    active_gen: u64,
    pipes: HashMap<u64, Arc<MemoryPipe>>,
    handles: Vec<JoinHandle<()>>,
}

struct MockByteDriver {
    state: Mutex<MockDriverState>,
    starts: AtomicUsize,
    closes: AtomicUsize,
    bootstrap_override: Mutex<Option<DaemonBootstrap>>,
    handler: ServerHandler,
}

impl MockByteDriver {
    fn new<F>(handler: F) -> Arc<Self>
    where
        F: Fn(u64, ConnectRequest, Arc<MemoryPipe>) + Send + Sync + 'static,
    {
        Arc::new(Self {
            state: Mutex::new(MockDriverState {
                next_gen: 0,
                active_gen: 0,
                pipes: HashMap::new(),
                handles: Vec::new(),
            }),
            starts: AtomicUsize::new(0),
            closes: AtomicUsize::new(0),
            bootstrap_override: Mutex::new(None),
            handler: Arc::new(handler),
        })
    }

    fn with_bootstrap(self: Arc<Self>, report: DaemonBootstrap) -> Arc<Self> {
        *self
            .bootstrap_override
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(report);
        self
    }

    fn start_count(&self) -> usize {
        self.starts.load(Ordering::Acquire)
    }

    fn close_count(&self) -> usize {
        self.closes.load(Ordering::Acquire)
    }

    fn drop_active_pipe(&self) {
        let pipe = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.pipes.get(&state.active_gen).cloned()
        };
        if let Some(p) = pipe {
            p.close_both();
        }
    }

    fn join_all(&self) {
        let handles: Vec<JoinHandle<()>> = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            for pipe in state.pipes.values() {
                pipe.close_both();
            }
            std::mem::take(&mut state.handles)
        };
        for h in handles {
            let _ = h.join();
        }
    }
}

impl Drop for MockByteDriver {
    fn drop(&mut self) {
        self.join_all();
    }
}

impl ByteChannelDriver for MockByteDriver {
    fn start(&self, request: ConnectRequest) -> Result<ConnectionInfo, SubprocessChannelError> {
        self.starts.fetch_add(1, Ordering::AcqRel);
        if request.cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Err(SubprocessChannelError::Cancelled);
        }

        let transport = match request.target {
            ChannelTarget::Ssh(_) => TransportKind::Ssh,
            ChannelTarget::Wsl(_) => TransportKind::Wsl,
        };

        let (loopback, bootstrap) = match &request.mode {
            ConnectMode::Direct { target } => (*target, None),
            ConnectMode::Bootstrap {
                expected_public_key,
                ..
            } => {
                let report = self
                    .bootstrap_override
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone()
                    .ok_or_else(|| SubprocessChannelError::DaemonNotInstalled {
                        transport,
                        detail: "mock daemon not installed".to_owned(),
                    })?;
                let host = report.host.as_ref().ok_or_else(|| {
                    SubprocessChannelError::DaemonNotRunning {
                        transport,
                        detail: "mock daemon not running".to_owned(),
                    }
                })?;
                if let Some(expected) = expected_public_key
                    && host.public_key != *expected
                {
                    return Err(SubprocessChannelError::HostKeyMismatch);
                }
                (LoopbackTarget::ipv4(host.port)?, Some(report))
            }
        };

        let pipe = MemoryPipe::new();
        let generation = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.next_gen += 1;
            let generation = state.next_gen;
            state.active_gen = generation;
            state.pipes.insert(generation, Arc::clone(&pipe));
            generation
        };

        let handler = Arc::clone(&self.handler);
        let pipe_for_srv = Arc::clone(&pipe);
        let handle = thread::spawn(move || handler(generation, request, pipe_for_srv));
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.handles.push(handle);
        }

        Ok(ConnectionInfo {
            generation,
            transport,
            pid: 4000 + generation as u32,
            loopback,
            bootstrap,
        })
    }

    fn send(&self, generation: u64, bytes: &[u8]) -> Result<(), SubprocessChannelError> {
        let pipe = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.active_gen != generation {
                return Err(SubprocessChannelError::StaleGeneration {
                    active: state.active_gen,
                    requested: generation,
                });
            }
            state.pipes.get(&generation).cloned()
        };
        pipe.ok_or(SubprocessChannelError::Closed)?
            .client_send(bytes)
    }

    fn send_with_timeout(
        &self,
        generation: u64,
        bytes: &[u8],
        _timeout: Duration,
    ) -> Result<(), SubprocessChannelError> {
        self.send(generation, bytes)
    }

    fn recv(
        &self,
        generation: u64,
        timeout: Duration,
    ) -> Result<RecvEvent, SubprocessChannelError> {
        let pipe = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.active_gen != generation {
                return Err(SubprocessChannelError::StaleGeneration {
                    active: state.active_gen,
                    requested: generation,
                });
            }
            state.pipes.get(&generation).cloned()
        };
        pipe.ok_or(SubprocessChannelError::Closed)?
            .client_recv(timeout)
    }

    fn cancel_current(&self) {
        self.drop_active_pipe();
    }

    fn close(&self, generation: u64) -> Result<Option<ExitSummary>, SubprocessChannelError> {
        self.closes.fetch_add(1, Ordering::AcqRel);
        let pipe = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.pipes.remove(&generation)
        };
        if let Some(p) = pipe {
            p.close_both();
            Ok(Some(ExitSummary {
                code: Some(0),
                problem: None,
                detail: String::new(),
            }))
        } else {
            Ok(None)
        }
    }

    fn close_current(&self) -> Option<ExitSummary> {
        let pipe = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let cur = state.active_gen;
            state.pipes.remove(&cur)
        };
        pipe.map(|p| {
            p.close_both();
            ExitSummary {
                code: Some(0),
                problem: None,
                detail: String::new(),
            }
        })
    }
}

fn server_accept_noise(
    pipe: &MemoryPipe,
    host_key: &StaticKeypair,
    expected_client_key: &[u8; 32],
) -> Option<FramedChannel> {
    let mut framer = StreamFramer::new(DEFAULT_MAX_BUFFERED_BYTES).ok()?;
    let mut msg1 = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let chunk = pipe.server_recv(Duration::from_millis(50))?;
        if chunk.is_empty() {
            continue;
        }
        let frames = framer.push(&chunk).ok()?;
        if !frames.is_empty() {
            msg1 = Some(frames[0].clone());
            break;
        }
    }
    let msg1 = msg1?;
    let mut responder = HandshakeResponder::new(ResponderConfig::paired(host_key)).ok()?;
    responder
        .read_message_1(&msg1, |k| k == expected_client_key)
        .ok()?;
    let (msg2, session) = responder.write_message_2(&[]).ok()?;
    let framed_msg2 = encode_stream_frame(&msg2).ok()?;
    if !pipe.server_send(&framed_msg2) {
        return None;
    }
    FramedChannel::new(session, NoiseChannelConfig::default()).ok()
}

fn server_send_json(pipe: &MemoryPipe, ch: &mut FramedChannel, val: &Value) -> bool {
    let Ok(wire) = ch.send_framed_bytes(&ChannelMessage::Json(val.clone())) else {
        return false;
    };
    pipe.server_send(&wire)
}

fn server_send_bytes(pipe: &MemoryPipe, ch: &mut FramedChannel, stream: u32, data: &[u8]) -> bool {
    let Ok(wire) = ch.send_framed_bytes(&ChannelMessage::Bytes {
        stream,
        data: data.to_vec(),
    }) else {
        return false;
    };
    pipe.server_send(&wire)
}

fn server_recv_messages(
    pipe: &MemoryPipe,
    ch: &mut FramedChannel,
    timeout: Duration,
) -> Option<Vec<ChannelMessage>> {
    let deadline = Instant::now() + timeout;
    let mut msgs = Vec::new();
    while Instant::now() < deadline {
        let chunk = pipe.server_recv(Duration::from_millis(30))?;
        if chunk.is_empty() {
            continue;
        }
        if ch.feed(&chunk, |m| msgs.push(m), |_| {}).is_err() {
            return None;
        }
        if !msgs.is_empty() {
            return Some(msgs);
        }
    }
    Some(Vec::new())
}

fn sample_welcome(
    host_id: &str,
    device_id: &str,
    resume_token: Option<&str>,
    resumed_request: Option<u64>,
    terminal: bool,
) -> Value {
    let mut obj = json!({
        "type": "welcome",
        "protocol": 4,
        "host": {
            "name": "DevBox",
            "platform": "linux",
            "version": "1.2.3",
            "deviceId": host_id,
        },
        "features": [DATA_LANE_FEATURE, "response-stream", "bytes"],
        "role": "control",
        "device": {
            "id": device_id,
            "name": "Workstation",
        },
        "terminal": terminal,
        "addresses": [{ "host": "127.0.0.1", "port": 22999 }],
    });
    if let Some(tok) = resume_token {
        obj["resume"] = Value::String(tok.to_owned());
    }
    if let Some(req) = resumed_request {
        obj["resumed"] = json!({ "request": req });
    }
    obj
}

fn sample_bootstrap(host_pub: &[u8; 32], port: u16) -> DaemonBootstrap {
    DaemonBootstrap {
        system: None,
        version: Some("1.2.3".to_owned()),
        host: Some(DaemonHostInfo {
            host_id: derive_host_id(host_pub),
            public_key: STANDARD.encode(host_pub),
            name: "DevBox".to_owned(),
            platform: "linux".to_owned(),
            version: "1.2.3".to_owned(),
            port,
            service: Some(true),
        }),
        service: Some(true),
        systemd: None,
        failed_exit: None,
    }
}

fn test_identity(seed: u8) -> HubIdentity {
    HubIdentity::from_private_bytes([seed; 32]).expect("valid x25519 private key")
}

fn test_host_keypair(seed: u8) -> Arc<StaticKeypair> {
    Arc::new(StaticKeypair::from_private([seed; 32]).expect("valid host key"))
}

fn fast_session_config() -> SessionConfig {
    let mut cfg = SessionConfig::desktop("1.0.0", "win32", "Workstation");
    cfg.welcome_timeout_ms = 2_000;
    cfg.resume_window_ms = 5_000;
    cfg
}

fn fast_reconnect_policy() -> ReconnectPolicy {
    ReconnectPolicy {
        auto_reconnect: true,
        initial_delay: Duration::from_millis(25),
        max_delay: Duration::from_millis(200),
        handshake_timeout: Duration::from_secs(2),
        default_request_timeout: Duration::from_secs(3),
    }
}

#[test]
fn construction_has_zero_side_effects() {
    let client_id = test_identity(0x11);
    let host_kp = test_host_keypair(0x22);
    let control = MockByteDriver::new(|_, _, _| panic!("driver must not be called on new()"));
    let data = MockByteDriver::new(|_, _, _| panic!("data driver must not be called on new()"));

    let config = SshHostHubConfig::direct(
        ChannelTarget::Ssh(SshTarget::new("dev@example.test")),
        LoopbackTarget::ipv4(22999).unwrap(),
        client_id,
        *host_kp.public_key(),
        fast_session_config(),
    );
    let hub = SshHostHub::with_drivers(config, control.clone(), data.clone()).unwrap();

    let snap = hub.snapshot();
    assert_eq!(snap.state, HubState::Idle);
    assert_eq!(snap.generation, 0);
    assert_eq!(
        snap.host_id.as_deref(),
        Some(derive_host_id(host_kp.public_key()).as_str())
    );
    assert!(!hub.is_online());
    assert_eq!(hub.online_generation(), None);
    assert_eq!(control.start_count(), 0);
    assert_eq!(data.start_count(), 0);

    // Calling RPC/notify before connect fails fast with NotOnline and never blocks.
    assert_eq!(
        hub.request(1, "host.info", Value::Null, Some(Duration::from_millis(50))),
        Err(HubError::NotOnline)
    );
    assert_eq!(
        hub.notify(1, "follow.ping", json!({})),
        Err(HubError::NotOnline)
    );

    drop(hub);
    assert_eq!(control.start_count(), 0);
    assert_eq!(data.start_count(), 0);
}

#[test]
fn unsupported_credentials_fail_closed_before_side_effects() {
    let client_id = test_identity(0x12);
    let host_kp = test_host_keypair(0x23);

    for kind in [
        UnsupportedAuthKind::Password,
        UnsupportedAuthKind::KeyPassphrase,
        UnsupportedAuthKind::ManagedPrivateKey,
        UnsupportedAuthKind::KeyboardInteractive,
    ] {
        let control = MockByteDriver::new(|_, _, _| panic!("must not spawn on unsupported auth"));
        let data = MockByteDriver::new(|_, _, _| panic!("must not spawn on unsupported auth"));
        let mut ssh = SshTarget::new("dev@example.test");
        ssh.auth = SshAuthMode::Unsupported(kind);
        let config = SshHostHubConfig::direct(
            ChannelTarget::Ssh(ssh),
            LoopbackTarget::ipv4(22999).unwrap(),
            client_id.clone(),
            *host_kp.public_key(),
            fast_session_config(),
        );
        let err = SshHostHub::with_drivers(config, control.clone(), data.clone()).unwrap_err();
        assert_eq!(err, HubError::UnsupportedCredential(kind));
        assert!(err.can_fallback_to_host());
        assert_eq!(err.code(), "needs_host");
        assert_eq!(control.start_count(), 0);
        assert_eq!(data.start_count(), 0);
    }
}

#[test]
fn rejects_unauthenticated_direct_and_mismatched_keys_without_host_fallback() {
    let client_id = test_identity(0x13);
    let expected_host = test_host_keypair(0x24);
    let wrong_host = test_host_keypair(0x25);

    // 1. Direct mode without pinned host key is rejected in preflight.
    let mut no_key_cfg = SshHostHubConfig::direct(
        ChannelTarget::Ssh(SshTarget::new("dev@example.test")),
        LoopbackTarget::ipv4(22999).unwrap(),
        client_id.clone(),
        *expected_host.public_key(),
        fast_session_config(),
    );
    no_key_cfg.expected_host_public_key = None;
    let control0 = MockByteDriver::new(|_, _, _| {});
    let data0 = MockByteDriver::new(|_, _, _| {});
    let err0 = SshHostHub::with_drivers(no_key_cfg, control0.clone(), data0).unwrap_err();
    assert_eq!(
        err0,
        HubError::InvalidConfig("direct_connect_requires_host_public_key")
    );
    assert!(!err0.can_fallback_to_host());
    assert_eq!(control0.start_count(), 0);

    // 2. Wrong responder static key fails Noise IK handshake and NEVER falls back to needs_host.
    let wrong_kp = Arc::clone(&wrong_host);
    let client_pub = *client_id.public_key();
    let control1 = MockByteDriver::new(move |_, _, pipe| {
        let _ = server_accept_noise(&pipe, &wrong_kp, &client_pub);
        pipe.close_both();
    });
    let data1 = MockByteDriver::new(|_, _, _| {});
    let mut cfg1 = SshHostHubConfig::direct(
        ChannelTarget::Ssh(SshTarget::new("dev@example.test")),
        LoopbackTarget::ipv4(22999).unwrap(),
        client_id.clone(),
        *expected_host.public_key(),
        fast_session_config(),
    );
    cfg1.reconnect = fast_reconnect_policy();
    let hub1 = SshHostHub::with_drivers(cfg1, control1.clone(), data1).unwrap();
    let err1 = hub1.connect().unwrap_err();
    assert!(!err1.can_fallback_to_host());
    assert_eq!(control1.start_count(), 1);
    hub1.close();

    // 3. Bootstrap returning mismatched host key fails with HostKeyMismatch (other_host).
    let control2 = MockByteDriver::new(|_, _, _| {})
        .with_bootstrap(sample_bootstrap(wrong_host.public_key(), 22999));
    let data2 = MockByteDriver::new(|_, _, _| {});
    let cfg2 = SshHostHubConfig::bootstrap(
        ChannelTarget::Ssh(SshTarget::new("dev@example.test")),
        client_id,
        fast_session_config(),
        None,
        Some(*expected_host.public_key()),
    );
    let hub2 = SshHostHub::with_drivers(cfg2, control2, data2).unwrap();
    let err2 = hub2.connect().unwrap_err();
    assert_eq!(err2, HubError::HostKeyMismatch);
    assert_eq!(err2.code(), "other_host");
    assert!(!err2.can_fallback_to_host());
    hub2.close();
}

#[test]
fn blocking_bootstrap_handshake_rpc_follow_and_sanitized_events() {
    let client_id = test_identity(0x14);
    let host_kp = test_host_keypair(0x26);
    let host_pub = *host_kp.public_key();
    let host_id = derive_host_id(&host_pub);
    let client_pub = *client_id.public_key();
    let client_dev_id = client_id.device_id().to_owned();
    let secret_resume_token = "SECRET_RESUME_TOKEN_NEVER_LEAK";

    let observed_notifies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let observed_notifies_srv = Arc::clone(&observed_notifies);
    let host_kp_srv = Arc::clone(&host_kp);
    let host_id_srv = host_id.clone();

    let control = MockByteDriver::new(move |_, _, pipe| {
        let Some(mut ch) = server_accept_noise(&pipe, &host_kp_srv, &client_pub) else {
            return;
        };
        let Some(msgs) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(2)) else {
            return;
        };
        assert_eq!(
            msgs.first().and_then(|m| match m {
                ChannelMessage::Json(v) => v.get("type").and_then(Value::as_str),
                _ => None,
            }),
            Some("hello")
        );

        let welcome = sample_welcome(
            &host_id_srv,
            &client_dev_id,
            Some(secret_resume_token),
            None,
            true,
        );
        assert!(server_send_json(&pipe, &mut ch, &welcome));

        // Emit one normal follow event, one forbidden browser.call, and one terminal event.
        assert!(server_send_json(
            &pipe,
            &mut ch,
            &json!({ "type": "event", "event": { "type": "follow.update", "seq": 1 } }),
        ));
        assert!(server_send_json(
            &pipe,
            &mut ch,
            &json!({ "type": "event", "event": { "type": "browser.call", "url": "http://x" } }),
        ));
        assert!(server_send_json(
            &pipe,
            &mut ch,
            &json!({ "type": "event", "event": { "type": "terminal.data", "id": "t1", "data": "hi" } }),
        ));

        while let Some(batch) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(3)) {
            if batch.is_empty() {
                continue;
            }
            for msg in batch {
                let ChannelMessage::Json(val) = msg else {
                    continue;
                };
                match val.get("type").and_then(Value::as_str) {
                    Some("request") => {
                        let id = val["id"].as_u64().unwrap();
                        let method = val["method"].as_str().unwrap();
                        if method == "sessions.list" {
                            let _ = server_send_json(
                                &pipe,
                                &mut ch,
                                &json!({ "type": "response", "id": id, "result": { "sessions": ["s1"] } }),
                            );
                        } else if method == "terminals.list" {
                            let _ = server_send_json(
                                &pipe,
                                &mut ch,
                                &json!({ "type": "response", "id": id, "result": { "terminals": [] } }),
                            );
                        }
                    }
                    Some("notify" | "pace" | "rename") => {
                        observed_notifies_srv
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(val);
                    }
                    _ => {}
                }
            }
        }
    })
    .with_bootstrap(sample_bootstrap(&host_pub, 22999));

    let data = MockByteDriver::new(|_, _, _| {});
    let mut cfg = SshHostHubConfig::bootstrap(
        ChannelTarget::Ssh(SshTarget::new("dev@example.test")),
        client_id.clone(),
        fast_session_config(),
        Some(SshDevice {
            public_key: client_id.public_key_base64(),
            name: "Workstation".to_owned(),
            kind: "desktop".to_owned(),
            platform: "win32".to_owned(),
            model: "Oinas".to_owned(),
        }),
        None,
    );
    cfg.reconnect = fast_reconnect_policy();

    // Verify Debug output never exposes keys.
    let cfg_debug = format!("{cfg:?}");
    assert!(!cfg_debug.contains(&client_id.public_key_base64()));

    let hub = SshHostHub::with_drivers(cfg, control.clone(), data).unwrap();
    let sub = hub.subscribe();

    let snap = hub.connect().expect("blocking bootstrap connect succeeds");
    assert_eq!(snap.state, HubState::Online);
    assert_eq!(snap.generation, 1);
    assert_eq!(snap.host_id.as_deref(), Some(host_id.as_str()));
    assert!(snap.bootstrap.is_some());
    assert!(snap.terminal_allowed);
    assert!(snap.supports_data_lane);
    // Resume bearer token MUST be stripped from snapshots and Debug output.
    assert_eq!(snap.welcome.as_ref().and_then(|w| w.resume.as_ref()), None);
    let hub_debug = format!("{hub:?}");
    assert!(!hub_debug.contains(secret_resume_token));

    // Verify request channel RPC, follow notify, pace, rename, and terminal allowlist.
    let req_ch = hub.request_channel().unwrap();
    assert_eq!(req_ch.generation(), 1);
    assert!(req_ch.is_active());

    let res = req_ch
        .request_json("sessions.list", json!({}), None)
        .unwrap();
    assert_eq!(res, json!({ "sessions": ["s1"] }));

    // Ordinary request() cannot bypass terminal_request() whitelist.
    assert_eq!(
        req_ch.request("terminals.list", json!({}), None),
        Err(HubError::OperationRestricted("use_terminal_request"))
    );
    // terminals.create with arbitrary command is forbidden.
    assert_eq!(
        req_ch.terminal_request("terminals.create", json!({ "command": "id" }), None),
        Err(HubError::OperationRestricted("terminal_command_forbidden"))
    );
    // Allowlisted terminal_request succeeds when welcome.terminal == true.
    let term_res = req_ch
        .terminal_request("terminals.list", json!({}), None)
        .unwrap();
    assert_eq!(term_res, json!({ "terminals": [] }));

    // Follow notify, pace, and rename.
    req_ch
        .notify("follow.subscribe", json!({ "sessionId": "s1" }))
        .unwrap();
    assert!(hub.send_pace(1, 500).unwrap());
    hub.send_rename(1, "Laptop").unwrap();

    // Verify sanitized events arrived and browser.call was dropped.
    let mut saw_connected = false;
    let mut saw_follow = false;
    let mut saw_terminal = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && !(saw_connected && saw_follow && saw_terminal) {
        if let Some(ev) = sub.recv_timeout(Duration::from_millis(200)) {
            match ev {
                HubEvent::Connected { welcome, .. } => {
                    assert_eq!(welcome.resume, None);
                    saw_connected = true;
                }
                HubEvent::HostEvent { event, .. } => {
                    assert_ne!(
                        event.get("type").and_then(Value::as_str),
                        Some("browser.call")
                    );
                    if event.get("type").and_then(Value::as_str) == Some("follow.update") {
                        saw_follow = true;
                    }
                }
                HubEvent::TerminalEvent { event, .. } => {
                    if event.get("type").and_then(Value::as_str) == Some("terminal.data") {
                        saw_terminal = true;
                    }
                }
                _ => {}
            }
        }
    }
    assert!(saw_connected && saw_follow && saw_terminal);

    // Wait briefly for server to observe notify/pace/rename frames.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let len = observed_notifies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        if len >= 3 || Instant::now() >= deadline {
            assert!(len >= 3, "expected notify, pace, and rename frames");
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }

    hub.close();
    assert_eq!(hub.snapshot().state, HubState::Closed);
    assert!(control.close_count() >= 1);
}

#[test]
fn keepalive_timeout_triggers_v2_resume_and_replays_pending_rpc() {
    let client_id = test_identity(0x15);
    let host_kp = test_host_keypair(0x27);
    let host_pub = *host_kp.public_key();
    let host_id = derive_host_id(&host_pub);
    let client_pub = *client_id.public_key();
    let client_dev_id = client_id.device_id().to_owned();

    let saw_ping_gen1 = Arc::new(AtomicBool::new(false));
    let saw_resume_gen2 = Arc::new(AtomicBool::new(false));
    let saw_ping_srv = Arc::clone(&saw_ping_gen1);
    let saw_resume_srv = Arc::clone(&saw_resume_gen2);
    let host_kp_srv = Arc::clone(&host_kp);
    let host_id_srv = host_id.clone();

    let control = MockByteDriver::new(move |tgen, _, pipe| {
        let Some(mut ch) = server_accept_noise(&pipe, &host_kp_srv, &client_pub) else {
            return;
        };
        let Some(msgs) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(2)) else {
            return;
        };
        let hello = match msgs.first() {
            Some(ChannelMessage::Json(v)) => v.clone(),
            _ => return,
        };

        if tgen == 1 {
            let welcome = sample_welcome(
                &host_id_srv,
                &client_dev_id,
                Some("resume-tok-1"),
                None,
                false,
            );
            assert!(server_send_json(&pipe, &mut ch, &welcome));
            // Accept an RPC and a ping without answering either so keepalive times out!
            while let Some(batch) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(2)) {
                for msg in batch {
                    if let ChannelMessage::Json(v) = msg
                        && v.get("type").and_then(Value::as_str) == Some("ping")
                    {
                        saw_ping_srv.store(true, Ordering::Release);
                    }
                }
            }
        } else {
            // Reconnect must present the v2 resume token.
            let resumed_tok = hello
                .get("resume")
                .and_then(|r| r.get("token"))
                .and_then(Value::as_str);
            if resumed_tok == Some("resume-tok-1") {
                saw_resume_srv.store(true, Ordering::Release);
            }
            let welcome = sample_welcome(
                &host_id_srv,
                &client_dev_id,
                Some("resume-tok-2"),
                Some(0),
                false,
            );
            assert!(server_send_json(&pipe, &mut ch, &welcome));
            // Answer the replayed RPC!
            while let Some(batch) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(3)) {
                for msg in batch {
                    if let ChannelMessage::Json(v) = msg
                        && v.get("type").and_then(Value::as_str) == Some("request")
                    {
                        let id = v["id"].as_u64().unwrap();
                        let _ = server_send_json(
                            &pipe,
                            &mut ch,
                            &json!({ "type": "response", "id": id, "result": { "replayed": true } }),
                        );
                    }
                }
            }
        }
    });

    let data = MockByteDriver::new(|_, _, _| {});
    let mut session_cfg = fast_session_config();
    session_cfg.direct_keepalive = KeepaliveTimings {
        quiet_ms: 40,
        answer_ms: 60,
        waiting_quiet_ms: Some(30),
        waiting_answer_ms: Some(50),
        waiting_early_compare_ms: None,
    };

    let mut cfg = SshHostHubConfig::direct(
        ChannelTarget::Ssh(SshTarget::new("dev@example.test")),
        LoopbackTarget::ipv4(22999).unwrap(),
        client_id,
        host_pub,
        session_cfg,
    );
    cfg.reconnect = fast_reconnect_policy();

    let hub = Arc::new(SshHostHub::with_drivers(cfg, control.clone(), data).unwrap());
    let snap = hub.connect().unwrap();
    assert_eq!(snap.generation, 1);

    // Send RPC on generation 1: transport 1 ignores it & ignores keepalive ping;
    // worker detects keepalive timeout, reconnects with resume token, and replays RPC!
    let ch = hub.request_channel().unwrap();
    let res = ch
        .request_json("projects.list", json!({}), Some(Duration::from_secs(4)))
        .expect("replayed RPC should succeed after v2 resume");
    assert_eq!(res, json!({ "replayed": true }));
    assert!(saw_ping_gen1.load(Ordering::Acquire));
    assert!(saw_resume_gen2.load(Ordering::Acquire));
    assert_eq!(hub.online_generation(), Some(1));

    hub.close();
}

#[test]
fn host_restart_bumps_generation_emits_resync_and_fences_stale_channels() {
    let client_id = test_identity(0x16);
    let host_kp = test_host_keypair(0x28);
    let host_pub = *host_kp.public_key();
    let host_id = derive_host_id(&host_pub);
    let client_pub = *client_id.public_key();
    let client_dev_id = client_id.device_id().to_owned();
    let host_kp_srv = Arc::clone(&host_kp);
    let host_id_srv = host_id.clone();

    let control = MockByteDriver::new(move |tgen, _, pipe| {
        let Some(mut ch) = server_accept_noise(&pipe, &host_kp_srv, &client_pub) else {
            return;
        };
        let Some(_) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(2)) else {
            return;
        };
        // Both transport 1 and transport 2 send fresh (non-resumed) welcome, simulating daemon restart.
        let welcome = sample_welcome(
            &host_id_srv,
            &client_dev_id,
            Some(&format!("tok-{tgen}")),
            None,
            false,
        );
        assert!(server_send_json(&pipe, &mut ch, &welcome));

        while let Some(batch) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(3)) {
            for msg in batch {
                if let ChannelMessage::Json(v) = msg
                    && v.get("type").and_then(Value::as_str) == Some("request")
                {
                    let id = v["id"].as_u64().unwrap();
                    let _ = server_send_json(
                        &pipe,
                        &mut ch,
                        &json!({ "type": "response", "id": id, "result": { "transport": tgen } }),
                    );
                }
            }
        }
    });

    let data = MockByteDriver::new(|_, _, _| {});
    let mut cfg = SshHostHubConfig::direct(
        ChannelTarget::Ssh(SshTarget::new("dev@example.test")),
        LoopbackTarget::ipv4(22999).unwrap(),
        client_id,
        host_pub,
        fast_session_config(),
    );
    cfg.reconnect = fast_reconnect_policy();

    let hub = SshHostHub::with_drivers(cfg, control.clone(), data).unwrap();
    let sub = hub.subscribe();
    let snap1 = hub.connect().unwrap();
    assert_eq!(snap1.generation, 1);
    let stale_channel = hub.request_channel().unwrap();

    // Drop transport 1; worker auto-reconnects, daemon returns non-resumed welcome -> gen 2 + Resync!
    control.drop_active_pipe();

    let mut saw_resync = false;
    let mut saw_gen2 = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !(saw_resync && saw_gen2) {
        if let Some(ev) = sub.recv_timeout(Duration::from_millis(200)) {
            match ev {
                HubEvent::Resync { .. } => saw_resync = true,
                HubEvent::Connected {
                    generation: 2,
                    resumed: false,
                    ..
                } => saw_gen2 = true,
                _ => {}
            }
        }
    }
    assert!(saw_resync && saw_gen2);
    assert_eq!(hub.online_generation(), Some(2));
    assert!(!stale_channel.is_active());
    assert_eq!(
        stale_channel.request_json("sessions.list", json!({}), None),
        Err(HubError::StaleGeneration {
            active: 2,
            requested: 1
        })
    );

    let fresh_channel = hub.request_channel().unwrap();
    assert_eq!(fresh_channel.generation(), 2);
    let res = fresh_channel
        .request_json("sessions.list", json!({}), None)
        .unwrap();
    assert_eq!(res, json!({ "transport": 2 }));

    hub.close();
}

#[test]
fn closing_removed_stops_auto_reconnect() {
    let client_id = test_identity(0x17);
    let host_kp = test_host_keypair(0x29);
    let host_pub = *host_kp.public_key();
    let host_id = derive_host_id(&host_pub);
    let client_pub = *client_id.public_key();
    let client_dev_id = client_id.device_id().to_owned();
    let host_kp_srv = Arc::clone(&host_kp);

    let control = MockByteDriver::new(move |_, _, pipe| {
        let Some(mut ch) = server_accept_noise(&pipe, &host_kp_srv, &client_pub) else {
            return;
        };
        let Some(_) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(2)) else {
            return;
        };
        let welcome = sample_welcome(&host_id, &client_dev_id, Some("tok"), None, false);
        assert!(server_send_json(&pipe, &mut ch, &welcome));
        thread::sleep(Duration::from_millis(20));
        let _ = server_send_json(
            &pipe,
            &mut ch,
            &json!({ "type": "closing", "reason": "removed" }),
        );
        pipe.close_both();
    });

    let data = MockByteDriver::new(|_, _, _| {});
    let mut cfg = SshHostHubConfig::direct(
        ChannelTarget::Ssh(SshTarget::new("dev@example.test")),
        LoopbackTarget::ipv4(22999).unwrap(),
        client_id,
        host_pub,
        fast_session_config(),
    );
    cfg.reconnect = fast_reconnect_policy();

    let hub = SshHostHub::with_drivers(cfg, control.clone(), data).unwrap();
    let sub = hub.subscribe();
    let _ = hub.connect().unwrap();

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut saw_closing = false;
    let mut saw_stopped = false;
    while Instant::now() < deadline && !(saw_closing && saw_stopped) {
        if let Some(ev) = sub.recv_timeout(Duration::from_millis(100)) {
            match ev {
                HubEvent::Closing {
                    reason: ClosingReason::Removed,
                    ..
                } => saw_closing = true,
                HubEvent::StateChanged {
                    state: HubState::Stopped,
                    ..
                } => saw_stopped = true,
                _ => {}
            }
        }
    }
    assert!(saw_closing && saw_stopped);
    thread::sleep(Duration::from_millis(100));
    // Must not attempt any second connection after `closing: removed`.
    assert_eq!(control.start_count(), 1);
    hub.close();
}

#[test]
fn tunnels_hub_data_control_port_and_authenticated_data_lane() {
    let client_id = test_identity(0x18);
    let host_kp = test_host_keypair(0x2a);
    let host_pub = *host_kp.public_key();
    let host_id = derive_host_id(&host_pub);
    let client_pub = *client_id.public_key();
    let client_dev_id = client_id.device_id().to_owned();

    let host_kp_ctrl = Arc::clone(&host_kp);
    let host_id_ctrl = host_id.clone();
    let dev_id_ctrl = client_dev_id.clone();
    let control = MockByteDriver::new(move |_, _, pipe| {
        let Some(mut ch) = server_accept_noise(&pipe, &host_kp_ctrl, &client_pub) else {
            return;
        };
        let Some(_) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(2)) else {
            return;
        };
        let welcome = sample_welcome(&host_id_ctrl, &dev_id_ctrl, Some("tok"), None, false);
        assert!(server_send_json(&pipe, &mut ch, &welcome));

        while let Some(batch) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(3)) {
            for msg in batch {
                let ChannelMessage::Json(val) = msg else {
                    continue;
                };
                if val.get("type").and_then(Value::as_str) != Some("request") {
                    continue;
                }
                let id = val["id"].as_u64().unwrap();
                let method = val["method"].as_str().unwrap();
                let reply = match method {
                    "host.info" => {
                        json!({ "type": "response", "id": id, "result": { "remoteDataControl": true } })
                    }
                    "settings.get" => json!({
                        "type": "response",
                        "id": id,
                        "result": { "remote": { "allowUserForwards": true, "allowLanForwards": false } }
                    }),
                    "settings.update" => json!({
                        "type": "response",
                        "id": id,
                        "result": { "remote": { "allowUserForwards": true, "allowLanForwards": true } }
                    }),
                    "forwards.status" => json!({
                        "type": "response",
                        "id": id,
                        "result": { "enabled": true, "activeTunnels": [] }
                    }),
                    "forwards.listPorts" => json!({
                        "type": "error",
                        "id": id,
                        "error": { "code": "unsupported", "message": "use data lane" }
                    }),
                    _ => json!({
                        "type": "error",
                        "id": id,
                        "error": { "code": "unknown_method", "message": "unknown" }
                    }),
                };
                let _ = server_send_json(&pipe, &mut ch, &reply);
            }
        }
    });

    // Authenticated Data Lane mock daemon speaking `hello { role: "data" }` -> `welcome` -> `lane.open` / `lane.ack`.
    let host_kp_data = Arc::clone(&host_kp);
    let host_id_data = host_id.clone();
    let data = MockByteDriver::new(move |_, _, pipe| {
        let Some(mut ch) = server_accept_noise(&pipe, &host_kp_data, &client_pub) else {
            return;
        };
        let Some(msgs) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(2)) else {
            return;
        };
        let hello = match msgs.first() {
            Some(ChannelMessage::Json(v)) => v,
            _ => return,
        };
        assert_eq!(hello.get("role").and_then(Value::as_str), Some("data"));

        let mut welcome = sample_welcome(&host_id_data, &client_dev_id, None, None, false);
        welcome["role"] = Value::String("data".to_owned());
        assert!(server_send_json(&pipe, &mut ch, &welcome));

        while let Some(batch) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(3)) {
            for msg in batch {
                let ChannelMessage::Json(val) = msg else {
                    continue;
                };
                if val.get("type").and_then(Value::as_str) == Some("lane.open") {
                    let stream = val["stream"].as_u64().unwrap() as u32;
                    assert!(server_send_json(
                        &pipe,
                        &mut ch,
                        &json!({ "type": "lane.ack", "stream": stream, "ok": true, "initWindow": 65536 }),
                    ));
                    let ports_payload = serde_json::to_vec(&json!([
                        { "host": "127.0.0.1", "port": 3000, "process": "vite" }
                    ]))
                    .unwrap();
                    assert!(server_send_bytes(&pipe, &mut ch, stream, &ports_payload));
                    assert!(server_send_json(
                        &pipe,
                        &mut ch,
                        &json!({ "type": "stream.end", "stream": stream }),
                    ));
                }
            }
        }
    });

    let mut cfg = SshHostHubConfig::direct(
        ChannelTarget::Ssh(SshTarget::new("dev@example.test")),
        LoopbackTarget::ipv4(22999).unwrap(),
        client_id,
        host_pub,
        fast_session_config(),
    );
    cfg.reconnect = fast_reconnect_policy();

    let hub = Arc::new(SshHostHub::with_drivers(cfg, control.clone(), data.clone()).unwrap());
    let snap = hub.connect().unwrap();
    assert_eq!(snap.generation, 1);

    // Exercise RemoteTunnelsHub trait directly.
    assert_eq!(hub.settings_generation(&host_id), Some(1));
    assert_eq!(hub.via_of_host(&host_id), TunnelVia::Direct);
    assert_eq!(hub.known_host_ids(), vec![host_id.clone()]);

    let port = hub.data_control_port(&host_id).unwrap();
    assert_eq!(port.generation(), 1);
    assert!(port.info().unwrap().remote_data_control);
    let settings = port.settings_get().unwrap();
    assert!(settings.allow_user_forwards);
    assert!(!settings.allow_lan_forwards);
    let updated = port
        .settings_update(&json!({ "remote": { "allowLanForwards": true } }))
        .unwrap();
    assert!(updated.allow_lan_forwards);
    assert!(port.forwards_status().unwrap().enabled);
    assert_eq!(
        port.list_host_ports().unwrap_err().code,
        PortErrorCode::Unsupported.as_str()
    );

    // Discover remote loopback ports over the on-demand authenticated Noise IK Data Lane!
    let ports =
        discover_remote_loopback_ports(&*hub, &host_id, 1, Some(Duration::from_secs(3)), None)
            .expect("discover_remote_loopback_ports over data lane");
    assert_eq!(ports.len(), 1);
    assert_eq!(ports[0].host, "127.0.0.1");
    assert_eq!(ports[0].port, 3000);
    assert_eq!(ports[0].process.as_deref(), Some("vite"));
    assert_eq!(data.start_count(), 1);

    // Stale generation is rejected on data stream open.
    let stale_err = hub
        .open_data_stream_for_generation(
            &host_id,
            99,
            TunnelLaneTarget::core_ports(),
            None,
            OpenStreamOptions::default(),
        )
        .unwrap_err();
    assert_eq!(stale_err.code, "session_closed");

    // Closing hub tears down both control and data drivers cleanly.
    hub.close();
    assert!(control.close_count() >= 1);
    assert!(data.close_count() >= 1);
}

struct BlockingStartDriver {
    state: Mutex<BlockingStartState>,
    cv: Condvar,
    starts: AtomicUsize,
    closes: AtomicUsize,
}

struct BlockingStartState {
    in_start: bool,
    cancelled: bool,
}

impl BlockingStartDriver {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(BlockingStartState {
                in_start: false,
                cancelled: false,
            }),
            cv: Condvar::new(),
            starts: AtomicUsize::new(0),
            closes: AtomicUsize::new(0),
        })
    }

    fn wait_until_started(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        while !guard.in_start {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self
                .cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next;
        }
        true
    }

    fn start_count(&self) -> usize {
        self.starts.load(Ordering::Acquire)
    }
}

impl ByteChannelDriver for BlockingStartDriver {
    fn start(&self, request: ConnectRequest) -> Result<ConnectionInfo, SubprocessChannelError> {
        self.starts.fetch_add(1, Ordering::AcqRel);
        if request.cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Err(SubprocessChannelError::Cancelled);
        }
        let wake = Arc::new((Mutex::new(false), Condvar::new()));
        let _guard = request.cancel.as_ref().and_then(|token| {
            let wake_c = Arc::clone(&wake);
            token.on_cancel(move || {
                let mut done = wake_c.0.lock().unwrap_or_else(PoisonError::into_inner);
                *done = true;
                wake_c.1.notify_all();
            })
        });
        {
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            st.in_start = true;
            self.cv.notify_all();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut done = wake.0.lock().unwrap_or_else(PoisonError::into_inner);
        while !*done {
            if self
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .cancelled
            {
                break;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(SubprocessChannelError::TimedOut {
                    stage: "bootstrap",
                    detail: "blocking mock timed out".to_owned(),
                });
            }
            let (next, _) = wake
                .1
                .wait_timeout(done, remaining.min(Duration::from_millis(50)))
                .unwrap_or_else(PoisonError::into_inner);
            done = next;
        }
        Err(SubprocessChannelError::Cancelled)
    }

    fn send(&self, _generation: u64, _bytes: &[u8]) -> Result<(), SubprocessChannelError> {
        Err(SubprocessChannelError::Closed)
    }

    fn send_with_timeout(
        &self,
        _generation: u64,
        _bytes: &[u8],
        _timeout: Duration,
    ) -> Result<(), SubprocessChannelError> {
        Err(SubprocessChannelError::Closed)
    }

    fn recv(
        &self,
        _generation: u64,
        _timeout: Duration,
    ) -> Result<RecvEvent, SubprocessChannelError> {
        Err(SubprocessChannelError::Closed)
    }

    fn cancel_current(&self) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.cancelled = true;
        self.cv.notify_all();
    }

    fn close(&self, _generation: u64) -> Result<Option<ExitSummary>, SubprocessChannelError> {
        self.closes.fetch_add(1, Ordering::AcqRel);
        Ok(None)
    }

    fn close_current(&self) -> Option<ExitSummary> {
        self.closes.fetch_add(1, Ordering::AcqRel);
        self.cancel_current();
        None
    }
}

#[test]
fn new_after_seeds_generations_strictly_above_floor_and_fences_stale_generations() {
    let client_id = test_identity(0x31);
    let host_kp = test_host_keypair(0x41);
    let host_pub = *host_kp.public_key();
    let host_id = derive_host_id(&host_pub);
    let client_pub = *client_id.public_key();
    let client_dev_id = client_id.device_id().to_owned();

    let make_driver = || {
        let kp = Arc::clone(&host_kp);
        let hid = host_id.clone();
        let dev_id = client_dev_id.clone();
        MockByteDriver::new(move |tgen, _, pipe| {
            let Some(mut ch) = server_accept_noise(&pipe, &kp, &client_pub) else {
                return;
            };
            let Some(_) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(2)) else {
                return;
            };
            let welcome = sample_welcome(&hid, &dev_id, Some(&format!("tok-{tgen}")), None, false);
            assert!(server_send_json(&pipe, &mut ch, &welcome));
            while let Some(batch) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(3)) {
                for msg in batch {
                    if let ChannelMessage::Json(v) = msg
                        && v.get("type").and_then(Value::as_str) == Some("request")
                    {
                        let id = v["id"].as_u64().unwrap();
                        let _ = server_send_json(
                            &pipe,
                            &mut ch,
                            &json!({ "type": "response", "id": id, "result": { "tgen": tgen } }),
                        );
                    }
                }
            }
        })
    };

    let mut cfg = SshHostHubConfig::direct(
        ChannelTarget::Ssh(SshTarget::new("dev@example.test")),
        LoopbackTarget::ipv4(22999).unwrap(),
        client_id.clone(),
        host_pub,
        fast_session_config(),
    );
    cfg.reconnect = fast_reconnect_policy();

    let control1 = make_driver();
    let data1 = MockByteDriver::new(|_, _, _| {});
    let hub1 = SshHostHub::with_drivers_after(cfg.clone(), 42, control1.clone(), data1).unwrap();
    let sub1 = hub1.subscribe();
    assert_eq!(hub1.snapshot().generation, 0);

    let snap1 = hub1.connect().unwrap();
    assert_eq!(snap1.generation, 43);
    assert_eq!(hub1.online_generation(), Some(43));
    assert_eq!(hub1.settings_generation(&host_id), Some(43));

    // Generations at or below floor are fenced with external generation numbers.
    for stale in [0u64, 1, 42] {
        assert_eq!(
            hub1.request(stale, "sessions.list", json!({}), None),
            Err(HubError::StaleGeneration {
                active: 43,
                requested: stale,
            })
        );
    }

    let ch1 = hub1.request_channel().unwrap();
    assert_eq!(ch1.generation(), 43);
    assert_eq!(
        ch1.request_json("sessions.list", json!({}), None).unwrap(),
        json!({ "tgen": 1 })
    );

    // Host restart (non-resumed welcome) advances generation from 43 to 44 and fences 43.
    control1.drop_active_pipe();
    let mut saw_resync_43 = false;
    let mut saw_connected_44 = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !(saw_resync_43 && saw_connected_44) {
        if let Some(ev) = sub1.recv_timeout(Duration::from_millis(200)) {
            match ev {
                HubEvent::Resync { generation: 43, .. } => saw_resync_43 = true,
                HubEvent::Connected {
                    generation: 44,
                    resumed: false,
                    ..
                } => saw_connected_44 = true,
                _ => {}
            }
        }
    }
    assert!(saw_resync_43 && saw_connected_44);
    assert_eq!(hub1.online_generation(), Some(44));
    assert_eq!(
        ch1.request_json("sessions.list", json!({}), None),
        Err(HubError::StaleGeneration {
            active: 44,
            requested: 43,
        })
    );

    hub1.close();
    let handoff_floor = hub1.snapshot().generation;
    assert_eq!(handoff_floor, 44);

    // Next owner seeded with handoff_floor strictly advances to 45 (never reuses 44).
    let control2 = make_driver();
    let data2 = MockByteDriver::new(|_, _, _| {});
    let hub2 = SshHostHub::with_drivers_after(cfg, handoff_floor, control2, data2).unwrap();
    let snap2 = hub2.connect().unwrap();
    assert_eq!(snap2.generation, 45);
    assert_eq!(hub2.online_generation(), Some(45));
    hub2.close();
}

#[test]
fn new_after_rejects_overflow_floor_and_fences_runtime_generation_overflow() {
    let client_id = test_identity(0x32);
    let host_kp = test_host_keypair(0x42);
    let host_pub = *host_kp.public_key();
    let host_id = derive_host_id(&host_pub);
    let client_pub = *client_id.public_key();
    let client_dev_id = client_id.device_id().to_owned();

    let mut cfg = SshHostHubConfig::direct(
        ChannelTarget::Ssh(SshTarget::new("dev@example.test")),
        LoopbackTarget::ipv4(22999).unwrap(),
        client_id,
        host_pub,
        fast_session_config(),
    );
    cfg.reconnect = fast_reconnect_policy();

    // Construction rejects floors at or above MAX_SAFE_GENERATION with zero side effects.
    for bad_floor in [MAX_SAFE_GENERATION, MAX_SAFE_GENERATION + 1, u64::MAX] {
        let err = SshHostHub::new_after(cfg.clone(), bad_floor).unwrap_err();
        assert_eq!(err, HubError::InvalidConfig("generation_floor_overflow"));
        assert!(!err.can_fallback_to_host());
    }

    // Floor = MAX_SAFE_GENERATION - 1 allows first generation = MAX_SAFE_GENERATION,
    // allows same-generation v2 resume, and fences any attempt to advance past MAX_SAFE_GENERATION.
    let kp_srv = Arc::clone(&host_kp);
    let hid_srv = host_id.clone();
    let dev_srv = client_dev_id.clone();
    let control = MockByteDriver::new(move |tgen, _, pipe| {
        let Some(mut ch) = server_accept_noise(&pipe, &kp_srv, &client_pub) else {
            return;
        };
        let Some(_) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(2)) else {
            return;
        };
        let welcome = if tgen == 2 {
            // Transport 2 resumes the same session at MAX_SAFE_GENERATION.
            sample_welcome(&hid_srv, &dev_srv, Some("tok-2"), Some(0), false)
        } else {
            // Transport 1 starts fresh; transport 3 simulates host restart (non-resumed -> overflow).
            sample_welcome(
                &hid_srv,
                &dev_srv,
                Some(&format!("tok-{tgen}")),
                None,
                false,
            )
        };
        assert!(server_send_json(&pipe, &mut ch, &welcome));
        while server_recv_messages(&pipe, &mut ch, Duration::from_secs(3)).is_some() {}
    });
    let data = MockByteDriver::new(|_, _, _| {});

    let hub = SshHostHub::with_drivers_after(cfg, MAX_SAFE_GENERATION - 1, control.clone(), data)
        .unwrap();
    let sub = hub.subscribe();

    let snap1 = hub.connect().unwrap();
    assert_eq!(snap1.generation, MAX_SAFE_GENERATION);
    assert_eq!(hub.online_generation(), Some(MAX_SAFE_GENERATION));

    // Drop transport 1 -> v2 resume succeeds at MAX_SAFE_GENERATION.
    control.drop_active_pipe();
    let mut saw_resumed = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !saw_resumed {
        if let Some(HubEvent::Connected {
            generation,
            resumed: true,
            ..
        }) = sub.recv_timeout(Duration::from_millis(200))
        {
            assert_eq!(generation, MAX_SAFE_GENERATION);
            saw_resumed = true;
        }
    }
    assert!(saw_resumed);
    assert_eq!(hub.online_generation(), Some(MAX_SAFE_GENERATION));

    // Drop transport 2 -> host restarts (non-resumed) -> would exceed MAX_SAFE_GENERATION -> fenced!
    control.drop_active_pipe();
    let mut saw_stopped_overflow = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !saw_stopped_overflow {
        if let Some(ev) = sub.recv_timeout(Duration::from_millis(200)) {
            match ev {
                HubEvent::Connected {
                    generation,
                    resumed: false,
                    ..
                } => panic!("must never go online past MAX_SAFE_GENERATION (got {generation})"),
                HubEvent::StateChanged {
                    state: HubState::Stopped,
                    generation,
                    error: Some(err),
                    ..
                } => {
                    assert_eq!(generation, MAX_SAFE_GENERATION);
                    assert_eq!(err.detail, "generation_overflow");
                    saw_stopped_overflow = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_stopped_overflow);
    assert_eq!(hub.snapshot().state, HubState::Stopped);
    assert_eq!(hub.snapshot().generation, MAX_SAFE_GENERATION);
    assert_eq!(hub.online_generation(), None);

    let starts_after_fence = control.start_count();
    assert_eq!(
        hub.connect().unwrap_err(),
        HubError::Protocol("generation_overflow")
    );
    assert_eq!(
        hub.start_background().unwrap_err(),
        HubError::Protocol("generation_overflow")
    );
    assert_eq!(
        hub.reconnect().unwrap_err(),
        HubError::Protocol("generation_overflow")
    );
    assert_eq!(control.start_count(), starts_after_fence);
    hub.close();
}

#[test]
fn close_and_disconnect_before_start_have_zero_side_effects_and_wake_subscribers() {
    let client_id = test_identity(0x33);
    let host_kp = test_host_keypair(0x43);
    let host_pub = *host_kp.public_key();
    let host_id = derive_host_id(&host_pub);
    let client_pub = *client_id.public_key();
    let client_dev_id = client_id.device_id().to_owned();

    let mut cfg = SshHostHubConfig::direct(
        ChannelTarget::Ssh(SshTarget::new("dev@example.test")),
        LoopbackTarget::ipv4(22999).unwrap(),
        client_id,
        host_pub,
        fast_session_config(),
    );
    cfg.reconnect = fast_reconnect_policy();

    // 1. Close before start wakes blocked subscriber immediately and prevents any later start.
    let control0 = MockByteDriver::new(|_, _, _| panic!("driver must never start after close"));
    let data0 = MockByteDriver::new(|_, _, _| panic!("data driver must never start"));
    let hub0 =
        Arc::new(SshHostHub::with_drivers_after(cfg.clone(), 10, control0.clone(), data0).unwrap());
    let sub0 = hub0.subscribe();

    let waiter_thread = thread::spawn(move || {
        let mut events = Vec::new();
        while let Some(ev) = sub0.recv() {
            events.push(ev);
        }
        events
    });

    hub0.close();
    hub0.close(); // idempotent

    let received = waiter_thread.join().unwrap();
    assert_eq!(received.len(), 1);
    assert!(matches!(
        received[0],
        HubEvent::Closed { generation: 0, .. }
    ));

    // Subscribing after close returns None immediately without blocking.
    let sub_after = hub0.subscribe();
    assert_eq!(sub_after.recv(), None);

    assert_eq!(hub0.connect().unwrap_err(), HubError::Closed);
    assert_eq!(hub0.start_background().unwrap_err(), HubError::Closed);
    assert_eq!(hub0.reconnect().unwrap_err(), HubError::Closed);
    assert_eq!(hub0.request_channel().unwrap_err(), HubError::Closed);
    assert_eq!(
        hub0.request(11, "host.info", Value::Null, None)
            .unwrap_err(),
        HubError::Closed
    );
    assert_eq!(control0.start_count(), 0);

    // 2. Disconnect before start does not spawn worker or poison/bump generation on later connect.
    let kp_srv = Arc::clone(&host_kp);
    let hid_srv = host_id.clone();
    let control1 = MockByteDriver::new(move |_, _, pipe| {
        let Some(mut ch) = server_accept_noise(&pipe, &kp_srv, &client_pub) else {
            return;
        };
        let Some(_) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(2)) else {
            return;
        };
        let welcome = sample_welcome(&hid_srv, &client_dev_id, Some("tok"), None, false);
        assert!(server_send_json(&pipe, &mut ch, &welcome));
        while server_recv_messages(&pipe, &mut ch, Duration::from_secs(3)).is_some() {}
    });
    let data1 = MockByteDriver::new(|_, _, _| {});
    let hub1 = SshHostHub::with_drivers_after(cfg, 10, control1.clone(), data1).unwrap();
    hub1.disconnect();
    assert_eq!(hub1.snapshot().state, HubState::Disconnected);
    assert_eq!(hub1.snapshot().generation, 0);
    assert_eq!(control1.start_count(), 0);

    let snap = hub1.connect().unwrap();
    assert_eq!(snap.state, HubState::Online);
    assert_eq!(snap.generation, 11);
    hub1.close();
}

#[test]
fn close_and_drop_interrupt_inflight_start_reconnect_backoff_and_pending_rpc() {
    let client_id = test_identity(0x34);
    let host_kp = test_host_keypair(0x44);
    let host_pub = *host_kp.public_key();
    let host_id = derive_host_id(&host_pub);
    let client_pub = *client_id.public_key();
    let client_dev_id = client_id.device_id().to_owned();

    // 1. Close while driver.start() is blocked wakes both connect_with_timeout() and close() promptly.
    let blocking_driver = BlockingStartDriver::new();
    let data0 = MockByteDriver::new(|_, _, _| {});
    let mut cfg0 = SshHostHubConfig::direct(
        ChannelTarget::Ssh(SshTarget::new("dev@example.test")),
        LoopbackTarget::ipv4(22999).unwrap(),
        client_id.clone(),
        host_pub,
        fast_session_config(),
    );
    cfg0.reconnect = fast_reconnect_policy();
    let hub0 =
        Arc::new(SshHostHub::with_drivers(cfg0.clone(), blocking_driver.clone(), data0).unwrap());
    let hub0_connect = Arc::clone(&hub0);
    let connect_thread =
        thread::spawn(move || hub0_connect.connect_with_timeout(Duration::from_secs(10), None));

    assert!(blocking_driver.wait_until_started(Duration::from_secs(2)));
    let close_started = Instant::now();
    hub0.close();
    assert!(
        close_started.elapsed() < Duration::from_secs(2),
        "close() blocked during in-flight driver.start()"
    );
    assert_eq!(connect_thread.join().unwrap(), Err(HubError::Closed));
    assert_eq!(blocking_driver.start_count(), 1);

    // 2. Disconnect / close while sleeping in long reconnect backoff returns immediately with no retry.
    let failing_control = MockByteDriver::new(|_, _, pipe| pipe.close_both());
    let data1 = MockByteDriver::new(|_, _, _| {});
    let mut cfg1 = cfg0.clone();
    cfg1.reconnect = ReconnectPolicy {
        auto_reconnect: true,
        initial_delay: Duration::from_secs(30),
        max_delay: Duration::from_secs(60),
        handshake_timeout: Duration::from_secs(2),
        default_request_timeout: Duration::from_secs(2),
    };
    let hub1 = SshHostHub::with_drivers(cfg1, failing_control.clone(), data1).unwrap();
    let sub1 = hub1.subscribe();
    hub1.start_background().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut saw_reconnecting = false;
    while Instant::now() < deadline && !saw_reconnecting {
        if let Some(HubEvent::StateChanged {
            state: HubState::Reconnecting,
            ..
        }) = sub1.recv_timeout(Duration::from_millis(100))
        {
            saw_reconnecting = true;
        }
    }
    assert!(saw_reconnecting);
    let stop_started = Instant::now();
    hub1.disconnect();
    let deadline = Instant::now() + Duration::from_secs(2);
    while hub1.snapshot().state != HubState::Disconnected && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(hub1.snapshot().state, HubState::Disconnected);
    hub1.close();
    assert!(stop_started.elapsed() < Duration::from_secs(2));
    assert_eq!(failing_control.start_count(), 1);

    // 3. Dropping hub while an RPC and subscriber are blocked wakes both promptly (no uninterruptible block).
    let kp_srv = Arc::clone(&host_kp);
    let hid_srv = host_id.clone();
    let silent_rpc_driver = MockByteDriver::new(move |_, _, pipe| {
        let Some(mut ch) = server_accept_noise(&pipe, &kp_srv, &client_pub) else {
            return;
        };
        let Some(_) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(2)) else {
            return;
        };
        let welcome = sample_welcome(&hid_srv, &client_dev_id, Some("tok"), None, false);
        assert!(server_send_json(&pipe, &mut ch, &welcome));
        // Accept RPCs without replying so the caller remains blocked until hub drop.
        while server_recv_messages(&pipe, &mut ch, Duration::from_secs(5)).is_some() {}
    });
    let data2 = MockByteDriver::new(|_, _, _| {});
    let hub2 = SshHostHub::with_drivers(cfg0, silent_rpc_driver, data2).unwrap();
    let sub2 = hub2.subscribe();
    let _ = hub2.connect().unwrap();
    let req_ch = hub2.request_channel().unwrap();

    let rpc_thread = thread::spawn(move || {
        req_ch.request_json("slow.call", json!({}), Some(Duration::from_secs(30)))
    });
    let sub_thread = thread::spawn(move || while sub2.recv().is_some() {});

    thread::sleep(Duration::from_millis(40));
    let drop_started = Instant::now();
    drop(hub2);
    assert_eq!(rpc_thread.join().unwrap(), Err(HubError::Closed));
    sub_thread.join().unwrap();
    assert!(
        drop_started.elapsed() < Duration::from_secs(2),
        "drop(hub) did not wake blocked RPC and subscriber promptly"
    );
}
