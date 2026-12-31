use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::client::{
    ClientForwardsManager, ClientForwardsManagerOptions, OpenClientTunnelParams,
    default_bind_loopback,
};
use super::forwards::{
    BrowserForward, CallbackForwardTransport, ClientForwards, ClientForwardsOptions,
    ForwardPortMapping, GenerationClientForwards, HttpForwardRewriter, MAX_PENDING_BYTES,
    SendBytesOutcome,
};
use super::mux::{
    BoundedChannelFrameTransport, CallbackFrameTransport, CancelToken, GenerationMuxRouter,
    LaneTarget, OpenStreamOptions, OutboundFrame, StreamEvent,
};
use super::service::{
    LiveRemoteTunnelsOptions, LiveRemoteTunnelsService, RemoteDataControlPort,
    RemoteHostForwardSettings, RemoteHostInfo, RemoteHubEvent, RemoteTunnelsHub, TunnelsService,
    UserForwardsStatus,
};
use super::validate::{
    ActiveUserForwardTunnel, DiscoveredLoopbackPort, HostAddressKind, PortError, TunnelVia,
    classify_host, is_valid_forward_host, parse_custom_forward_target, sanitize_label,
    sanitize_process_name,
};

/// Starts a real loopback echo server on an ephemeral port and returns `(port, stop_flag)`.
fn start_loopback_echo_server() -> (u16, Arc<AtomicBool>) {
    let listener =
        TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).expect("bind echo");
    let port = listener.local_addr().expect("echo addr").port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    thread::spawn(move || {
        loop {
            match listener.accept() {
                Ok((mut socket, _)) => {
                    if stop_bg.load(Ordering::Acquire) {
                        drop(socket);
                        break;
                    }
                    thread::spawn(move || {
                        let mut buf = [0u8; 8192];
                        loop {
                            match socket.read(&mut buf) {
                                Ok(0) => {
                                    let _ = socket.shutdown(Shutdown::Write);
                                    break;
                                }
                                Ok(n) => {
                                    if socket.write_all(&buf[..n]).is_err() {
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                    });
                }
                Err(_) => break,
            }
        }
    });
    (port, stop)
}

fn stop_loopback_server(port: u16, stop: &AtomicBool) {
    stop.store(true, Ordering::Release);
    let _ = TcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        Duration::from_millis(100),
    );
}

fn can_connect_loopback(port: u16) -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        Duration::from_millis(150),
    )
    .is_ok()
}

fn free_loopback_port() -> u16 {
    let listener =
        TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).expect("ephemeral bind");
    listener.local_addr().expect("local addr").port()
}

#[test]
fn host_classification_and_sanitization_match_shared_contracts() {
    assert_eq!(classify_host("127.0.0.1").kind, HostAddressKind::Loopback);
    assert_eq!(classify_host("::1").kind, HostAddressKind::Loopback);
    assert_eq!(
        classify_host("app.localhost").kind,
        HostAddressKind::Loopback
    );
    assert_eq!(
        classify_host("::ffff:127.0.0.1").canonical_ip.as_deref(),
        Some("127.0.0.1")
    );
    assert_eq!(
        classify_host("192.168.1.50").kind,
        HostAddressKind::PrivateLan
    );
    assert_eq!(classify_host("fd12::1").kind, HostAddressKind::PrivateLan);
    assert_eq!(classify_host("0.0.0.0").kind, HostAddressKind::Unspecified);
    assert_eq!(classify_host("::").kind, HostAddressKind::Unspecified);
    assert_eq!(classify_host("8.8.8.8").kind, HostAddressKind::Public);
    assert_eq!(
        classify_host("169.254.1.2").kind,
        HostAddressKind::LinkLocal
    );

    assert!(is_valid_forward_host("127.0.0.1"));
    assert!(is_valid_forward_host("::1"));
    assert!(is_valid_forward_host("192.168.1.50"));
    assert!(is_valid_forward_host("dev.local"));
    assert!(!is_valid_forward_host("0.0.0.0"));
    assert!(!is_valid_forward_host("::"));
    assert!(!is_valid_forward_host("8.8.8.8"));
    assert!(!is_valid_forward_host("[::1]"));
    assert!(!is_valid_forward_host("fe80::1%eth0"));
    assert!(!is_valid_forward_host("64:ff9b::127.0.0.1"));

    assert_eq!(
        parse_custom_forward_target("5173", false).map(|t| (t.remote_host, t.remote_port)),
        Some((None, 5173))
    );
    assert_eq!(
        parse_custom_forward_target("localhost:3000", false)
            .map(|t| (t.remote_host, t.remote_port)),
        Some((Some("127.0.0.1".to_string()), 3000))
    );
    assert!(parse_custom_forward_target("192.168.1.25:8080", false).is_none());
    assert_eq!(
        parse_custom_forward_target("192.168.1.25:8080", true)
            .map(|t| (t.remote_host, t.remote_port)),
        Some((Some("192.168.1.25".to_string()), 8080))
    );

    assert_eq!(
        sanitize_process_name("/usr/bin/vite --secret-token=NEVER").as_deref(),
        Some("vite")
    );
    assert_eq!(
        sanitize_process_name("node\\x20--inspect=secret").as_deref(),
        Some("node")
    );
    assert_eq!(
        sanitize_label("Phone\u{202E}\t  Dev\x07", "fallback"),
        "Phone Dev"
    );
}

#[test]
fn mux_enforces_credit_backpressure_window_bounds_and_generation_isolation() {
    let (tx, rx) = mpsc::sync_channel(64);
    let router = Arc::new(GenerationMuxRouter::new(Arc::new(
        BoundedChannelFrameTransport::new(tx),
    )));

    let open_router = Arc::clone(&router);
    let open_thread = thread::spawn(move || {
        open_router.open_stream(
            "host-a",
            2,
            LaneTarget::core_forward(),
            None,
            OpenStreamOptions {
                init_window: Some(128),
                timeout: Some(Duration::from_secs(5)),
                cancel: None,
            },
        )
    });

    let open_frame = rx.recv_timeout(Duration::from_secs(2)).expect("lane.open");
    assert_eq!(open_frame.host_id, "host-a");
    assert_eq!(open_frame.generation, 2);
    let stream_id = match &open_frame.frame {
        OutboundFrame::Json(v) => {
            assert_eq!(v["type"], "lane.open");
            assert_eq!(v["target"]["service"], "forward");
            assert_eq!(v["initWindow"], 128);
            v["stream"].as_u64().expect("stream") as u32
        }
        _ => panic!("expected lane.open json"),
    };

    // Stale generation ack is ignored.
    assert!(!router.route_json(
        "host-a",
        1,
        &json!({ "type": "lane.ack", "stream": stream_id, "ok": true, "initWindow": 64 })
    ));

    // Matching generation ack grants 64 bytes initial send credit.
    assert!(router.route_json(
        "host-a",
        2,
        &json!({ "type": "lane.ack", "stream": stream_id, "ok": true, "initWindow": 64 })
    ));
    let stream = open_thread.join().expect("join").expect("opened stream");
    assert_eq!(stream.send_credit(), 64);

    // Writing 150 bytes emits 64 bytes then blocks waiting for `lane.credit`.
    let write_stream = Arc::clone(&stream);
    let payload: Vec<u8> = (0u8..150u8).collect();
    let payload_copy = payload.clone();
    let write_done = Arc::new(AtomicBool::new(false));
    let write_done_bg = Arc::clone(&write_done);
    let writer_thread = thread::spawn(move || {
        write_stream.write(&payload_copy, None).expect("write");
        write_done_bg.store(true, Ordering::Release);
    });

    let first = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("first chunk");
    let mut received = Vec::new();
    match first.frame {
        OutboundFrame::Bytes { stream: sid, data } => {
            assert_eq!(sid, stream_id);
            assert_eq!(data.len(), 64);
            received.extend_from_slice(&data);
        }
        _ => panic!("expected bytes frame"),
    }
    // Writer must remain paused until credit arrives.
    assert!(rx.recv_timeout(Duration::from_millis(60)).is_err());
    assert!(!write_done.load(Ordering::Acquire));

    // Grant 128 bytes credit -> remaining 86 bytes arrive immediately.
    assert!(router.route_json(
        "host-a",
        2,
        &json!({ "type": "lane.credit", "stream": stream_id, "addBytes": 128 })
    ));
    let second = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("second chunk");
    match second.frame {
        OutboundFrame::Bytes { stream: sid, data } => {
            assert_eq!(sid, stream_id);
            assert_eq!(data.len(), 86);
            received.extend_from_slice(&data);
        }
        _ => panic!("expected second bytes frame"),
    }
    writer_thread.join().expect("writer join");
    assert_eq!(received, payload);

    // Incoming data exceeding receive window (128 bytes) triggers automatic `stream.cancel`.
    assert!(router.route_bytes("host-a", 2, stream_id, &[1u8; 64]));
    assert!(router.route_bytes("host-a", 2, stream_id, &[2u8; 65]));
    let cancel_frame = rx.recv_timeout(Duration::from_secs(2)).expect("cancel");
    match cancel_frame.frame {
        OutboundFrame::Json(v) => {
            assert_eq!(v["type"], "stream.cancel");
            assert_eq!(v["stream"], stream_id);
            assert_eq!(v["error"]["code"], "invalid_params");
        }
        _ => panic!("expected stream.cancel json"),
    }
    assert!(stream.is_closed());
}

#[test]
fn real_loopback_end_to_end_core_forward_and_core_ports_roundtrip() {
    let (echo_port, echo_stop) = start_loopback_echo_server();

    // Wire a real loopback responder on the other side of `GenerationMuxRouter`.
    struct ResponderState {
        router: Mutex<Option<Arc<GenerationMuxRouter>>>,
        sockets: Mutex<HashMap<u32, TcpStream>>,
    }
    let resp = Arc::new(ResponderState {
        router: Mutex::new(None),
        sockets: Mutex::new(HashMap::new()),
    });

    let resp_tx = Arc::clone(&resp);
    let transport = Arc::new(CallbackFrameTransport::new(
        move |host_id, generation, frame| {
            let router = resp_tx
                .router
                .lock()
                .unwrap()
                .clone()
                .expect("router attached");
            let host_id = host_id.to_string();
            match frame {
                OutboundFrame::Json(v) => {
                    let kind = v["type"].as_str().unwrap_or("");
                    let stream_id = v["stream"].as_u64().unwrap_or(0) as u32;
                    if kind == "lane.open" {
                        let service = v["target"]["service"].as_str().unwrap_or("");
                        if service == "ports" {
                            let router_bg = Arc::clone(&router);
                            thread::spawn(move || {
                                router_bg.route_json(
                                    &host_id,
                                    generation,
                                    &json!({ "type": "lane.ack", "stream": stream_id, "ok": true, "initWindow": 65536 }),
                                );
                                let body = serde_json::to_vec(&json!([
                                    { "host": "127.0.0.1", "port": echo_port, "process": "echo-srv --secret=DO_NOT_LEAK" }
                                ]))
                                .unwrap();
                                router_bg.route_bytes(&host_id, generation, stream_id, &body);
                                router_bg.route_json(
                                    &host_id,
                                    generation,
                                    &json!({ "type": "stream.end", "stream": stream_id }),
                                );
                            });
                        } else if service == "forward" {
                            let target_port = v["meta"]["port"].as_u64().unwrap_or(0) as u16;
                            let resp_bg = Arc::clone(&resp_tx);
                            let router_bg = Arc::clone(&router);
                            thread::spawn(move || {
                                if target_port == 9999 {
                                    router_bg.route_json(
                                        &host_id,
                                        generation,
                                        &json!({
                                            "type": "lane.ack",
                                            "stream": stream_id,
                                            "ok": false,
                                            "error": { "code": "forbidden", "message": "Blocked port" }
                                        }),
                                    );
                                    return;
                                }
                                let Ok(mut upstream) = TcpStream::connect(SocketAddr::from((
                                    Ipv4Addr::LOCALHOST,
                                    target_port,
                                ))) else {
                                    router_bg.route_json(
                                        &host_id,
                                        generation,
                                        &json!({
                                            "type": "lane.ack",
                                            "stream": stream_id,
                                            "ok": false,
                                            "error": { "code": "unavailable", "message": "Refused" }
                                        }),
                                    );
                                    return;
                                };
                                let write_half = upstream.try_clone().expect("clone upstream");
                                resp_bg
                                    .sockets
                                    .lock()
                                    .unwrap()
                                    .insert(stream_id, write_half);
                                router_bg.route_json(
                                    &host_id,
                                    generation,
                                    &json!({ "type": "lane.ack", "stream": stream_id, "ok": true, "initWindow": 65536 }),
                                );
                                let mut buf = [0u8; 8192];
                                loop {
                                    match upstream.read(&mut buf) {
                                        Ok(0) => {
                                            router_bg.route_json(
                                                &host_id,
                                                generation,
                                                &json!({ "type": "stream.end", "stream": stream_id }),
                                            );
                                            break;
                                        }
                                        Ok(n) => {
                                            router_bg.route_bytes(
                                                &host_id,
                                                generation,
                                                stream_id,
                                                &buf[..n],
                                            );
                                        }
                                        Err(_) => {
                                            router_bg.route_json(
                                                &host_id,
                                                generation,
                                                &json!({ "type": "stream.cancel", "stream": stream_id }),
                                            );
                                            break;
                                        }
                                    }
                                }
                                resp_bg.sockets.lock().unwrap().remove(&stream_id);
                            });
                        }
                    } else if kind == "stream.end" {
                        if let Some(sock) = resp_tx.sockets.lock().unwrap().get(&stream_id) {
                            let _ = sock.shutdown(Shutdown::Write);
                        }
                    } else if kind == "stream.cancel" {
                        if let Some(sock) = resp_tx.sockets.lock().unwrap().remove(&stream_id) {
                            let _ = sock.shutdown(Shutdown::Both);
                        }
                    }
                }
                OutboundFrame::Bytes { stream, data } => {
                    let maybe_sock = resp_tx
                        .sockets
                        .lock()
                        .unwrap()
                        .get(&stream)
                        .and_then(|s| s.try_clone().ok());
                    if let Some(mut sock) = maybe_sock {
                        let _ = sock.write_all(&data);
                        let len = data.len();
                        let router_bg = Arc::clone(&router);
                        thread::spawn(move || {
                            router_bg.route_json(
                                &host_id,
                                generation,
                                &json!({ "type": "lane.credit", "stream": stream, "addBytes": len }),
                            );
                        });
                    }
                }
            }
            Ok(())
        },
    ));

    let router = Arc::new(GenerationMuxRouter::new(transport));
    *resp.router.lock().unwrap() = Some(Arc::clone(&router));

    struct TestHostState {
        generation: Option<u64>,
        remote_data_control: bool,
        allow_user_forwards: bool,
        allow_lan_forwards: bool,
        list_ports_unsupported: bool,
        ports: Vec<DiscoveredLoopbackPort>,
        active_tunnels: Vec<ActiveUserForwardTunnel>,
    }

    struct SharedHub {
        router: Arc<GenerationMuxRouter>,
        hosts: Arc<Mutex<HashMap<String, TestHostState>>>,
    }
    struct SharedPort {
        host_id: String,
        generation: u64,
        hosts: Arc<Mutex<HashMap<String, TestHostState>>>,
    }
    impl RemoteDataControlPort for SharedPort {
        fn generation(&self) -> u64 {
            self.generation
        }
        fn info(&self) -> Result<RemoteHostInfo, PortError> {
            let map = self.hosts.lock().unwrap();
            let e = map.get(&self.host_id).unwrap();
            Ok(RemoteHostInfo {
                remote_data_control: e.remote_data_control,
            })
        }
        fn settings_get(&self) -> Result<RemoteHostForwardSettings, PortError> {
            let map = self.hosts.lock().unwrap();
            let e = map.get(&self.host_id).unwrap();
            Ok(RemoteHostForwardSettings {
                allow_user_forwards: e.allow_user_forwards,
                allow_lan_forwards: e.allow_lan_forwards,
            })
        }
        fn settings_update(&self, patch: &Value) -> Result<RemoteHostForwardSettings, PortError> {
            let mut map = self.hosts.lock().unwrap();
            let e = map.get_mut(&self.host_id).unwrap();
            if let Some(v) = patch
                .pointer("/remote/allowUserForwards")
                .and_then(Value::as_bool)
            {
                e.allow_user_forwards = v;
            }
            if let Some(v) = patch
                .pointer("/remote/allowLanForwards")
                .and_then(Value::as_bool)
            {
                e.allow_lan_forwards = v;
            }
            Ok(RemoteHostForwardSettings {
                allow_user_forwards: e.allow_user_forwards,
                allow_lan_forwards: e.allow_lan_forwards,
            })
        }
        fn forwards_status(&self) -> Result<UserForwardsStatus, PortError> {
            let map = self.hosts.lock().unwrap();
            let e = map.get(&self.host_id).unwrap();
            Ok(UserForwardsStatus {
                enabled: e.allow_user_forwards,
                active_tunnels: e.active_tunnels.clone(),
            })
        }
        fn disconnect_all_forwards(&self) -> Result<UserForwardsStatus, PortError> {
            let mut map = self.hosts.lock().unwrap();
            let e = map.get_mut(&self.host_id).unwrap();
            e.active_tunnels.clear();
            Ok(UserForwardsStatus {
                enabled: e.allow_user_forwards,
                active_tunnels: Vec::new(),
            })
        }
        fn list_host_ports(&self) -> Result<Vec<DiscoveredLoopbackPort>, PortError> {
            let map = self.hosts.lock().unwrap();
            let e = map.get(&self.host_id).unwrap();
            if e.list_ports_unsupported {
                return Err(PortError::new("unknown_method", "unsupported"));
            }
            Ok(e.ports.clone())
        }
    }
    impl RemoteTunnelsHub for SharedHub {
        fn settings_generation(&self, host_id: &str) -> Option<u64> {
            self.hosts.lock().unwrap().get(host_id)?.generation
        }
        fn data_control_port(
            &self,
            host_id: &str,
        ) -> Result<Arc<dyn RemoteDataControlPort>, PortError> {
            let generation = self
                .settings_generation(host_id)
                .ok_or_else(|| PortError::new("unavailable", "offline"))?;
            Ok(Arc::new(SharedPort {
                host_id: host_id.to_string(),
                generation,
                hosts: Arc::clone(&self.hosts),
            }))
        }
        fn via_of_host(&self, host_id: &str) -> TunnelVia {
            if host_id == "host-a" {
                TunnelVia::Direct
            } else {
                TunnelVia::Relay
            }
        }
        fn open_data_stream_for_generation(
            &self,
            host_id: &str,
            generation: u64,
            target: LaneTarget,
            meta: Option<Map<String, Value>>,
            options: OpenStreamOptions,
        ) -> Result<Arc<super::mux::MuxStreamHandle>, PortError> {
            if self.settings_generation(host_id) != Some(generation) {
                return Err(PortError::new("unavailable", "stale generation"));
            }
            self.router
                .open_stream(host_id, generation, target, meta, options)
        }
        fn known_host_ids(&self) -> Vec<String> {
            self.hosts.lock().unwrap().keys().cloned().collect()
        }
    }

    let hosts = Arc::new(Mutex::new(HashMap::from([
        (
            "host-a".to_string(),
            TestHostState {
                generation: Some(1),
                remote_data_control: true,
                allow_user_forwards: true,
                allow_lan_forwards: false,
                list_ports_unsupported: true,
                ports: Vec::new(),
                active_tunnels: Vec::new(),
            },
        ),
        (
            "host-b".to_string(),
            TestHostState {
                generation: Some(2),
                remote_data_control: false,
                allow_user_forwards: false,
                allow_lan_forwards: false,
                list_ports_unsupported: true,
                ports: Vec::new(),
                active_tunnels: Vec::new(),
            },
        ),
    ])));

    let hub = Arc::new(SharedHub {
        router: Arc::clone(&router),
        hosts: Arc::clone(&hosts),
    });
    let svc = TunnelsService::new(
        hub,
        LiveRemoteTunnelsOptions {
            is_blocked_local_port: Some(Arc::new(|p| p == 49_999)),
            ..Default::default()
        },
    );

    // 1. `id != 0` rejected with `invalid_session_id`; unknown host rejected with `operation_restricted`.
    assert_eq!(
        svc.handle(
            1,
            &json!({ "action": "tunnels", "hostId": "host-a", "generation": 1, "op": "status" })
        ),
        Err("invalid_session_id")
    );
    assert_eq!(
        svc.handle(
            0,
            &json!({ "action": "tunnels", "hostId": "host-unknown", "generation": 1, "op": "status" })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        svc.handle(
            0,
            &json!({ "action": "tunnels", "hostId": "host-a", "generation": 9, "op": "status" })
        ),
        Err("session_closed")
    );

    // 2. `status` falls back to Data Lane `core:ports` and strips CLI secrets from process name.
    let status = svc
        .handle(
            0,
            &json!({ "action": "hostTunnels", "hostId": "host-a", "generation": 1, "op": "status" }),
        )
        .expect("status");
    assert_eq!(
        status["ports"],
        json!([{ "host": "127.0.0.1", "port": echo_port, "process": "echo-srv" }])
    );
    assert!(!status.to_string().contains("DO_NOT_LEAK"));

    // 3. Policy guards: legacy host read-only, LAN disabled -> operation_restricted, bad target -> invalid_request,
    // blocked remote port -> operation_restricted, blocked local port -> operation_restricted.
    assert_eq!(
        svc.handle(
            0,
            &json!({
                "action": "hostTunnels",
                "hostId": "host-b",
                "generation": 2,
                "op": "setToggle",
                "field": "allowUserForwards",
                "value": true
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        svc.handle(
            0,
            &json!({
                "action": "hostTunnels",
                "hostId": "host-a",
                "generation": 1,
                "op": "openTunnel",
                "target": "192.168.1.25:8080"
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        svc.handle(
            0,
            &json!({
                "action": "hostTunnels",
                "hostId": "host-a",
                "generation": 1,
                "op": "openTunnel",
                "target": "not-a-port"
            })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        svc.handle(
            0,
            &json!({
                "action": "hostTunnels",
                "hostId": "host-a",
                "generation": 1,
                "op": "openTunnel",
                "remotePort": 9999
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        svc.handle(
            0,
            &json!({
                "action": "hostTunnels",
                "hostId": "host-a",
                "generation": 1,
                "op": "openTunnel",
                "remotePort": echo_port,
                "localPort": 49999
            })
        ),
        Err("operation_restricted")
    );

    // 4. Open real loopback tunnel and round-trip TCP bytes with half-close.
    let opened = svc
        .handle(
            0,
            &json!({
                "action": "hostTunnels",
                "hostId": "host-a",
                "generation": 1,
                "op": "openTunnel",
                "remotePort": echo_port
            }),
        )
        .expect("openTunnel");
    let local_port = opened["opened"]["localPort"].as_u64().expect("localPort") as u16;
    let tunnel_id = opened["opened"]["id"].as_str().expect("id").to_string();
    assert_eq!(opened["opened"]["localHost"], "127.0.0.1");
    assert_eq!(opened["opened"]["remotePort"], echo_port);
    assert_eq!(opened["opened"]["via"], "direct");
    assert_eq!(
        opened["snapshot"]["clientTunnels"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let mut client =
        TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, local_port))).expect("connect");
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    let message = b"hello-oinas-native-rust-core-forward-roundtrip";
    client.write_all(message).expect("write");
    client.shutdown(Shutdown::Write).expect("half-close");
    let mut echoed = Vec::new();
    client.read_to_end(&mut echoed).expect("read_to_end");
    assert_eq!(echoed, message);

    // 5. Cross-host closeTunnel returns not_found; owner closeTunnel releases listener immediately.
    assert_eq!(
        svc.handle(
            0,
            &json!({
                "action": "hostTunnels",
                "hostId": "host-b",
                "generation": 2,
                "op": "closeTunnel",
                "tunnelId": tunnel_id
            })
        ),
        Err("not_found")
    );
    let closed = svc
        .handle(
            0,
            &json!({
                "action": "hostTunnels",
                "hostId": "host-a",
                "generation": 1,
                "op": "closeTunnel",
                "tunnelId": tunnel_id
            }),
        )
        .expect("closeTunnel");
    assert_eq!(closed["closedId"], tunnel_id);
    assert!(
        closed["snapshot"]["clientTunnels"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(!can_connect_loopback(local_port));

    // 6. disconnectAll requires confirmed: true; hub Closed event closes active host tunnels.
    assert_eq!(
        svc.handle(
            0,
            &json!({
                "action": "hostTunnels",
                "hostId": "host-a",
                "generation": 1,
                "op": "disconnectAll",
                "confirmed": false
            })
        ),
        Err("invalid_request")
    );
    let opened2 = svc
        .handle(
            0,
            &json!({
                "action": "hostTunnels",
                "hostId": "host-a",
                "generation": 1,
                "op": "openTunnel",
                "remotePort": echo_port
            }),
        )
        .expect("openTunnel 2");
    let local_port2 = opened2["opened"]["localPort"].as_u64().unwrap() as u16;
    assert_eq!(svc.list_client_tunnels(Some("host-a")).len(), 1);
    svc.on_hub_event(&RemoteHubEvent::Closed {
        host_id: "host-a".to_string(),
    });
    router.close_host("host-a", "Remote host disconnected");
    assert!(svc.list_client_tunnels(Some("host-a")).is_empty());
    assert!(!can_connect_loopback(local_port2));

    svc.close();
    router.close_all("test cleanup");
    stop_loopback_server(echo_port, &echo_stop);
}

#[test]
fn client_forwards_manager_enforces_quotas_cancellation_and_clean_listener_teardown() {
    let (tx, _rx) = mpsc::channel();
    let router = Arc::new(GenerationMuxRouter::new(Arc::new(
        super::mux::ChannelFrameTransport::new(tx),
    )));

    // Immediate ack helper on a separate callback transport so open() completes synchronously.
    let instant_router_slot: Arc<Mutex<Option<Arc<GenerationMuxRouter>>>> =
        Arc::new(Mutex::new(None));
    let slot_cb = Arc::clone(&instant_router_slot);
    let instant_transport = Arc::new(CallbackFrameTransport::new(
        move |host_id, generation, frame| {
            if let OutboundFrame::Json(v) = frame
                && v["type"] == "lane.open"
            {
                let sid = v["stream"].as_u64().unwrap() as u32;
                let host = host_id.to_string();
                let r = slot_cb.lock().unwrap().clone().unwrap();
                thread::spawn(move || {
                    r.route_json(
                        &host,
                        generation,
                        &json!({ "type": "lane.ack", "stream": sid, "ok": true, "initWindow": 65536 }),
                    );
                });
            }
            Ok(())
        },
    ));
    let instant_router = Arc::new(GenerationMuxRouter::new(instant_transport));
    *instant_router_slot.lock().unwrap() = Some(Arc::clone(&instant_router));

    let bind_entered = Arc::new(Barrier::new(2));
    let bind_release = Arc::new((Mutex::new(false), Condvar::new()));
    let bound_port_slot = Arc::new(Mutex::new(0u16));
    let changed_calls = Arc::new(AtomicUsize::new(0));

    let entered_cb = Arc::clone(&bind_entered);
    let release_cb = Arc::clone(&bind_release);
    let port_cb = Arc::clone(&bound_port_slot);
    let r_open = Arc::clone(&instant_router);
    let mut opts = ClientForwardsManagerOptions::new(Arc::new(move |host, target, meta, o| {
        r_open.open_stream(host, 1, target, meta, o)
    }));
    opts.max_per_owner = 2;
    opts.listen_loopback = Some(Arc::new(move |port| {
        let (listener, bound) = default_bind_loopback(port)?;
        *port_cb.lock().unwrap() = bound;
        entered_cb.wait();
        let (lock, cv) = &*release_cb;
        let mut ready = lock.lock().unwrap();
        while !*ready {
            ready = cv.wait(ready).unwrap();
        }
        Ok((listener, bound))
    }));
    let changed_cb = Arc::clone(&changed_calls);
    opts.on_changed = Some(Arc::new(move || {
        changed_cb.fetch_add(1, Ordering::Relaxed);
    }));

    let manager = Arc::new(ClientForwardsManager::new(opts));
    let mgr_open = Arc::clone(&manager);
    let open_thread = thread::spawn(move || {
        mgr_open.open(
            "owner-a",
            OpenClientTunnelParams {
                host_id: "host-1".to_string(),
                remote_host: None,
                remote_port: 4001,
                local_port: None,
            },
        )
    });

    // Wait until the real loopback listener is bound, then cancel owner-a before open finishes.
    bind_entered.wait();
    let bound_port = *bound_port_slot.lock().unwrap();
    assert!(bound_port > 0);
    assert!(can_connect_loopback(bound_port));

    assert_eq!(manager.close_by_owner("owner-a", "Owner closed"), 0);
    {
        let (lock, cv) = &*bind_release;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    let err = open_thread
        .join()
        .expect("join")
        .expect_err("cancelled open must fail");
    assert_eq!(err.code, "unavailable");
    assert_eq!(err.message, "Owner closed");
    assert!(manager.list("owner-a").is_empty());
    assert_eq!(changed_calls.load(Ordering::Relaxed), 0);
    // The cancelled listener was dropped immediately so the exact port is free again.
    let rebind = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, bound_port)));
    assert!(rebind.is_ok(), "cancelled listener port must be released");
    drop(rebind);

    // Disposed manager rejects future opens immediately.
    manager.dispose("Shutting down");
    let after_dispose = manager
        .open(
            "owner-a",
            OpenClientTunnelParams {
                host_id: "host-1".to_string(),
                remote_host: None,
                remote_port: 4002,
                local_port: None,
            },
        )
        .expect_err("disposed");
    assert_eq!(after_dispose.code, "unavailable");
    assert_eq!(after_dispose.message, "Shutting down");

    router.close_all("cleanup");
    instant_router.close_all("cleanup");
}

#[test]
fn client_forwards_preferred_port_fallback_http_rewrite_and_backpressure() {
    // 1. Occupy one local port so ClientForwards must fall back to an ephemeral port and rewrite HTTP headers.
    let occupied =
        TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).expect("occupy port");
    let remote_frontend_port = occupied.local_addr().unwrap().port();

    // 2. Wire an in-memory host responder that parses the rewritten HTTP request and responds with
    //    ACAO + Location referencing the remote port.
    let next_id = Arc::new(AtomicU32::new(1));
    let sent_json = Arc::new(Mutex::new(Vec::<Value>::new()));
    let pending_mode = Arc::new(AtomicBool::new(false));
    let forwards_slot: Arc<Mutex<Option<Arc<ClientForwards>>>> = Arc::new(Mutex::new(None));
    let captured_requests = Arc::new(Mutex::new(HashMap::<u32, Vec<u8>>::new()));

    let json_log = Arc::clone(&sent_json);
    let bytes_req = Arc::clone(&captured_requests);
    let bytes_fwd = Arc::clone(&forwards_slot);
    let bytes_pending = Arc::clone(&pending_mode);
    let end_req = Arc::clone(&captured_requests);
    let end_fwd = Arc::clone(&forwards_slot);

    let transport = Arc::new(CallbackForwardTransport::new(
        move |msg| {
            json_log.lock().unwrap().push(msg.clone());
            if msg["type"] == "stream.end" {
                let sid = msg["stream"].as_u64().unwrap() as u32;
                let req_bytes = end_req.lock().unwrap().remove(&sid).unwrap_or_default();
                let req_text = String::from_utf8_lossy(&req_bytes).to_string();
                let fwd = end_fwd.lock().unwrap().clone().unwrap();
                thread::spawn(move || {
                    let body = req_text;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: http://localhost:{remote_frontend_port}\r\nLocation: http://localhost:{remote_frontend_port}/after\r\nContent-Length: {}\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    fwd.bytes(sid, response.as_bytes());
                    fwd.message(&json!({ "type": "stream.end", "stream": sid }));
                });
            }
            true
        },
        move |stream, data| {
            bytes_req
                .lock()
                .unwrap()
                .entry(stream)
                .or_default()
                .extend_from_slice(&data);
            if bytes_pending.load(Ordering::Acquire) {
                let _ = bytes_fwd.lock().unwrap().as_ref();
                SendBytesOutcome::Pending
            } else {
                SendBytesOutcome::Sent
            }
        },
        move || next_id.fetch_add(2, Ordering::Relaxed),
    ));

    let forwards = Arc::new(ClientForwards::new(ClientForwardsOptions::new(transport)));
    *forwards_slot.lock().unwrap() = Some(Arc::clone(&forwards));

    // Generation router registers this host generation.
    let gen_forwards = GenerationClientForwards::new();
    gen_forwards.register("host-1", 1, Arc::clone(&forwards));

    let local_port = forwards
        .listen(
            "s1",
            BrowserForward::new("localhost", remote_frontend_port),
            &[],
        )
        .expect("listen fallback");
    assert_ne!(local_port, remote_frontend_port);
    // Calling listen again returns the exact same port.
    assert_eq!(
        forwards.listen(
            "s1",
            BrowserForward::new("localhost", remote_frontend_port),
            &[],
        ),
        Some(local_port)
    );

    // Send HTTP/1.1 request with local fallback port headers; verify remote saw rewritten headers
    // and client receives rewritten ACAO & Location headers!
    let mut sock =
        TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, local_port))).expect("connect");
    sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let req = format!(
        "GET /app HTTP/1.1\r\nHost: localhost:{local_port}\r\nOrigin: http://localhost:{local_port}\r\nReferer: http://localhost:{local_port}/home\r\n\r\n"
    );
    sock.write_all(req.as_bytes()).expect("write req");
    sock.shutdown(Shutdown::Write).expect("half-close req");
    let mut resp_bytes = Vec::new();
    sock.read_to_end(&mut resp_bytes).expect("read resp");
    let resp_text = String::from_utf8(resp_bytes).expect("utf8");

    assert!(resp_text.contains(&format!(
        "Access-Control-Allow-Origin: http://localhost:{local_port}\r\n"
    )));
    assert!(resp_text.contains(&format!(
        "Location: http://localhost:{local_port}/after\r\n"
    )));
    // Echoed request body proves the host saw the original remote port in Host, Origin, Referer.
    assert!(resp_text.contains(&format!("Host: localhost:{remote_frontend_port}\r\n")));
    assert!(resp_text.contains(&format!(
        "Origin: http://localhost:{remote_frontend_port}\r\n"
    )));
    assert!(resp_text.contains(&format!(
        "Referer: http://localhost:{remote_frontend_port}/home\r\n"
    )));

    // Stale generation routing returns false.
    assert!(!gen_forwards.route_bytes("host-1", 99, 1, b"stale"));

    // Verify preferred port bind when free and immediate release on close().
    let target_free = free_loopback_port();
    let bound_free = forwards
        .listen("s2", BrowserForward::new("localhost", target_free), &[])
        .expect("listen free");
    assert!(bound_free >= 1024);
    forwards.close("s2");
    assert!(!can_connect_loopback(bound_free));

    // Closing the host closes all remaining listeners.
    gen_forwards.close_host("host-1");
    assert!(!forwards.has_active());
    assert!(!can_connect_loopback(local_port));
    drop(occupied);
}

#[test]
fn mux_cancellation_wakes_open_and_recv_immediately_and_client_forwards_enforces_reserved_limit() {
    let (tx, rx) = mpsc::sync_channel(16);
    let router = Arc::new(GenerationMuxRouter::new(Arc::new(
        BoundedChannelFrameTransport::new(tx),
    )));

    // Cancelling an in-flight `open_stream` emits `stream.cancel` and wakes immediately.
    let cancel = CancelToken::new();
    let cancel_bg = cancel.clone();
    let router_open = Arc::clone(&router);
    let open_handle = thread::spawn(move || {
        router_open.open_stream(
            "host-c",
            5,
            LaneTarget::core_forward(),
            None,
            OpenStreamOptions {
                timeout: Some(Duration::from_secs(10)),
                cancel: Some(cancel_bg),
                ..Default::default()
            },
        )
    });
    let open_frame = rx.recv_timeout(Duration::from_secs(2)).expect("lane.open");
    let open_sid = match open_frame.frame {
        OutboundFrame::Json(v) => v["stream"].as_u64().unwrap() as u32,
        _ => panic!("expected lane.open"),
    };
    cancel.cancel("host reset");
    let open_err = match open_handle.join().expect("join") {
        Ok(_) => panic!("cancelled open_stream must fail"),
        Err(err) => err,
    };
    assert_eq!(open_err.code, "unavailable");
    let cancel_msg = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("stream.cancel");
    match cancel_msg.frame {
        OutboundFrame::Json(v) => {
            assert_eq!(v["type"], "stream.cancel");
            assert_eq!(v["stream"], open_sid);
        }
        _ => panic!("expected stream.cancel"),
    }

    // Closing the host wakes a blocked `recv_next` with `StreamEvent::Closed`.
    let router_open2 = Arc::clone(&router);
    let open_handle2 = thread::spawn(move || {
        router_open2.open_stream(
            "host-c",
            5,
            LaneTarget::core_forward(),
            None,
            OpenStreamOptions::default(),
        )
    });
    let open_frame2 = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("lane.open 2");
    let sid2 = match open_frame2.frame {
        OutboundFrame::Json(v) => v["stream"].as_u64().unwrap() as u32,
        _ => panic!("expected lane.open 2"),
    };
    assert!(router.route_json(
        "host-c",
        5,
        &json!({ "type": "lane.ack", "stream": sid2, "ok": true, "initWindow": 4096 })
    ));
    let stream2 = open_handle2.join().expect("join2").expect("stream2");
    let recv_stream = Arc::clone(&stream2);
    let recv_handle =
        thread::spawn(move || recv_stream.recv_next(Some(Duration::from_secs(5)), None));
    thread::sleep(Duration::from_millis(20));
    router.close_host("host-c", "link dropped");
    let event = recv_handle
        .join()
        .expect("recv join")
        .expect("closed event");
    assert!(matches!(event, StreamEvent::Closed(Some(err)) if err.code == "unavailable"));

    // ClientForwards returns None when all 5 ephemeral attempts are reserved, then succeeds once freed.
    let all_reserved = Arc::new(AtomicBool::new(true));
    let reserved_checks = Arc::new(AtomicUsize::new(0));
    let next_id = Arc::new(AtomicU32::new(1));
    let transport = Arc::new(CallbackForwardTransport::new(
        |_| true,
        |_, _| SendBytesOutcome::Sent,
        move || next_id.fetch_add(2, Ordering::Relaxed),
    ));
    let mut opts = ClientForwardsOptions::new(transport);
    let flag_cb = Arc::clone(&all_reserved);
    let count_cb = Arc::clone(&reserved_checks);
    opts.is_port_reserved = Some(Arc::new(move |_| {
        count_cb.fetch_add(1, Ordering::Relaxed);
        flag_cb.load(Ordering::Acquire)
    }));
    let forwards = ClientForwards::new(opts);
    // Port 80 is privileged (< 1024), so only ephemeral attempts hit `is_port_reserved`.
    assert_eq!(
        forwards.listen("s1", BrowserForward::new("localhost", 80), &[]),
        None
    );
    assert_eq!(reserved_checks.load(Ordering::Relaxed), 5);
    all_reserved.store(false, Ordering::Release);
    assert!(
        forwards
            .listen("s1", BrowserForward::new("localhost", 80), &[])
            .is_some()
    );
    forwards.close_all();
}

#[test]
fn http_forward_rewriter_preserves_foreign_origin_and_websocket_upgrade_passthrough() {
    let mappings = Arc::new(|| {
        vec![ForwardPortMapping {
            local_port: 51234,
            remote_port: 5173,
        }]
    });
    let mut rw = HttpForwardRewriter::new(51234, 5173, mappings);

    let ws_req = b"GET /hmr HTTP/1.1\r\nHost: localhost:51234\r\nOrigin: http://localhost:51234\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\nping-hmr";
    let out_req: Vec<u8> = rw.client_to_host(ws_req).into_iter().flatten().collect();
    let out_req_str = String::from_utf8(out_req).unwrap();
    assert!(out_req_str.contains("Host: localhost:5173\r\n"));
    assert!(out_req_str.contains("Origin: http://localhost:5173\r\n"));
    assert!(out_req_str.ends_with("\r\n\r\nping-hmr"));

    let ws_res = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\necho:ping-hmr";
    let out_res: Vec<u8> = rw.host_to_client(ws_res).into_iter().flatten().collect();
    assert_eq!(out_res, ws_res);

    // Foreign origin is never rewritten.
    let mut rw2 = HttpForwardRewriter::new(
        51234,
        5173,
        Arc::new(|| {
            vec![ForwardPortMapping {
                local_port: 51234,
                remote_port: 5173,
            }]
        }),
    );
    let foreign_req =
        b"GET /api HTTP/1.1\r\nHost: localhost:51234\r\nOrigin: https://evil.example\r\n\r\n";
    let out_foreign: Vec<u8> = rw2
        .client_to_host(foreign_req)
        .into_iter()
        .flatten()
        .collect();
    let out_foreign_str = String::from_utf8(out_foreign).unwrap();
    assert!(out_foreign_str.contains("Origin: https://evil.example\r\n"));
    assert_eq!(MAX_PENDING_BYTES, 1024 * 1024);
}

#[test]
fn live_tunnels_service_lan_toggle_drops_only_non_loopback_tunnels() {
    let router_slot: Arc<Mutex<Option<Arc<GenerationMuxRouter>>>> = Arc::new(Mutex::new(None));
    let slot_cb = Arc::clone(&router_slot);
    let transport = Arc::new(CallbackFrameTransport::new(
        move |host_id, generation, frame| {
            if let OutboundFrame::Json(v) = frame
                && v["type"] == "lane.open"
            {
                let sid = v["stream"].as_u64().unwrap() as u32;
                let host = host_id.to_string();
                let r = slot_cb.lock().unwrap().clone().unwrap();
                thread::spawn(move || {
                    r.route_json(
                        &host,
                        generation,
                        &json!({ "type": "lane.ack", "stream": sid, "ok": true, "initWindow": 65536 }),
                    );
                });
            }
            Ok(())
        },
    ));
    let router = Arc::new(GenerationMuxRouter::new(transport));
    *router_slot.lock().unwrap() = Some(Arc::clone(&router));

    struct ToggleHub {
        router: Arc<GenerationMuxRouter>,
        allow_lan: Arc<AtomicBool>,
    }
    struct TogglePort {
        allow_lan: Arc<AtomicBool>,
    }
    impl RemoteDataControlPort for TogglePort {
        fn generation(&self) -> u64 {
            3
        }
        fn info(&self) -> Result<RemoteHostInfo, PortError> {
            Ok(RemoteHostInfo {
                remote_data_control: true,
            })
        }
        fn settings_get(&self) -> Result<RemoteHostForwardSettings, PortError> {
            Ok(RemoteHostForwardSettings {
                allow_user_forwards: true,
                allow_lan_forwards: self.allow_lan.load(Ordering::Acquire),
            })
        }
        fn settings_update(&self, patch: &Value) -> Result<RemoteHostForwardSettings, PortError> {
            if let Some(v) = patch
                .pointer("/remote/allowLanForwards")
                .and_then(Value::as_bool)
            {
                self.allow_lan.store(v, Ordering::Release);
            }
            self.settings_get()
        }
        fn forwards_status(&self) -> Result<UserForwardsStatus, PortError> {
            Ok(UserForwardsStatus {
                enabled: true,
                active_tunnels: Vec::new(),
            })
        }
        fn disconnect_all_forwards(&self) -> Result<UserForwardsStatus, PortError> {
            self.forwards_status()
        }
        fn list_host_ports(&self) -> Result<Vec<DiscoveredLoopbackPort>, PortError> {
            Ok(Vec::new())
        }
    }
    impl RemoteTunnelsHub for ToggleHub {
        fn settings_generation(&self, host_id: &str) -> Option<u64> {
            (host_id == "host-a").then_some(3)
        }
        fn data_control_port(
            &self,
            _host_id: &str,
        ) -> Result<Arc<dyn RemoteDataControlPort>, PortError> {
            Ok(Arc::new(TogglePort {
                allow_lan: Arc::clone(&self.allow_lan),
            }))
        }
        fn via_of_host(&self, _host_id: &str) -> TunnelVia {
            TunnelVia::Direct
        }
        fn open_data_stream_for_generation(
            &self,
            host_id: &str,
            generation: u64,
            target: LaneTarget,
            meta: Option<Map<String, Value>>,
            options: OpenStreamOptions,
        ) -> Result<Arc<super::mux::MuxStreamHandle>, PortError> {
            self.router
                .open_stream(host_id, generation, target, meta, options)
        }
    }

    let hub = Arc::new(ToggleHub {
        router: Arc::clone(&router),
        allow_lan: Arc::new(AtomicBool::new(true)),
    });
    let svc = LiveRemoteTunnelsService::new(hub, LiveRemoteTunnelsOptions::default());
    let shown: HashSet<String> = HashSet::from(["host-a".to_string()]);

    let loop_open = svc
        .handle(
            &json!({ "action": "hostTunnels", "hostId": "host-a", "generation": 3, "op": "openTunnel", "remotePort": 5173 }),
            Some(&shown),
        )
        .expect("loopback open");
    let lan_open = svc
        .handle(
            &json!({ "action": "hostTunnels", "hostId": "host-a", "generation": 3, "op": "openTunnel", "target": "192.168.1.25:8080" }),
            Some(&shown),
        )
        .expect("lan open");
    let loop_id = loop_open["opened"]["id"].as_str().unwrap().to_string();
    let lan_port = lan_open["opened"]["localPort"].as_u64().unwrap() as u16;
    assert_eq!(svc.list_client_tunnels(Some("host-a")).len(), 2);

    let after_off = svc
        .handle(
            &json!({ "action": "hostTunnels", "hostId": "host-a", "generation": 3, "op": "setToggle", "field": "allowLanForwards", "value": false }),
            Some(&shown),
        )
        .expect("disable lan");
    assert_eq!(after_off["allowLanForwards"], false);
    let remaining = after_off["clientTunnels"].as_array().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0]["id"], loop_id);
    assert!(!can_connect_loopback(lan_port));

    svc.close();
    router.close_all("cleanup");
}
