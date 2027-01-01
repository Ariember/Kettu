use super::{rpc::Daemon, *};
use crate::transport::{
    channel::{
        ChannelConfig, ChannelMessage, FramedChannel, HandshakeResponder, ResponderConfig,
        read_framed_message, write_framed_message,
    },
    session::{
        HelloRole, KEEPALIVE_VERSION, KeepaliveAction, KeepaliveState, KeepaliveTimings,
        MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, PortErrorCode, normalize_device_name, parse_hello,
    },
};
use std::{collections::HashSet, sync::mpsc};

pub(super) struct Host {
    pub(super) name: String,
    pub(super) key: StaticKeypair,
    root: PathBuf,
    rpc: Arc<Daemon>,
}

pub(super) fn platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(windows) {
        "win32"
    } else {
        "linux"
    }
}

impl Host {
    pub(super) fn new(root: PathBuf, key: StaticKeypair) -> Self {
        let name = std::env::var("HOSTNAME")
            .ok()
            .or_else(|| fs::read_to_string("/etc/hostname").ok())
            .and_then(|v| normalize_device_name(&v))
            .unwrap_or_else(|| "Oinas".to_owned());
        Self {
            name,
            key,
            rpc: Arc::new(Daemon::new(root.join("Oinas"))),
            root,
        }
    }

    fn welcome(&self, hello: &Value, key: &[u8; 32]) -> ResultOf<(Value, u32)> {
        let hello = parse_hello(hello).ok_or(INVALID)?;
        if hello.protocol.min > PROTOCOL_VERSION
            || hello.protocol.max < MIN_PROTOCOL_VERSION
            || hello.role == Some(HelloRole::Data)
            || hello.standby.is_some()
            || hello.client.kind != "desktop"
        {
            return Err(RESTRICTED);
        }
        let name = device(&self.root, key)?.ok_or(RESTRICTED)?;
        let version = hello.protocol.max.min(PROTOCOL_VERSION);
        Ok((
            json!({"type":"welcome","protocol":version,
            "host":{"name":self.name,"platform":platform(),"version":VERSION,"deviceId":derive_host_id(self.key.public_key())},
            "features":[crate::transport::session::HOST_FS_FEATURE],"role":"owner","terminal":false,"device":{"id":derive_host_id(key),"name":name},"addresses":[]}),
            version,
        ))
    }
}

fn error(id: u64, reason: &'static str) -> Value {
    let code = match reason {
        INVALID | "invalid_path" | "invalid_project_path" => "invalid_params",
        RESTRICTED => "restricted",
        "session_busy" => "busy",
        "unsupported_op" | "unsupported_agent" => "unsupported",
        other if PortErrorCode::from_wire(other).is_some() => other,
        _ => "internal",
    };
    json!({"type":"error","id":id,"error":{"code":code,"message":reason}})
}

fn send(socket: &mut TcpStream, channel: &mut FramedChannel, frame: Value) -> ResultOf<()> {
    let wire = channel
        .send_framed_bytes(&ChannelMessage::Json(frame))
        .map_err(|_| FAILED)?;
    socket.write_all(&wire).map_err(|_| FAILED)
}

pub(super) fn session(host: Arc<Host>, mut socket: TcpStream) -> ResultOf<()> {
    let hello_timeout = Duration::from_secs(10);
    socket.set_nodelay(true).map_err(|_| FAILED)?;
    socket
        .set_read_timeout(Some(hello_timeout))
        .map_err(|_| FAILED)?;
    socket
        .set_write_timeout(Some(hello_timeout))
        .map_err(|_| FAILED)?;
    let mut responder =
        HandshakeResponder::new(ResponderConfig::paired(&host.key)).map_err(|_| FAILED)?;
    let first = read_framed_message(&mut socket)
        .map_err(|_| INVALID)?
        .ok_or(INVALID)?;
    let peer = responder
        .read_message_1(&first, |key| matches!(device(&host.root, key), Ok(Some(_))))
        .map_err(|_| RESTRICTED)?
        .remote_static_key;
    let (reply, session) = responder.write_message_2(&[]).map_err(|_| FAILED)?;
    write_framed_message(&mut socket, &reply).map_err(|_| FAILED)?;
    let mut channel = FramedChannel::new(session, ChannelConfig::default()).map_err(|_| FAILED)?;
    let mut input = vec![0; 65536];
    let started = Instant::now();
    let mut last_checked = started;
    let mut keep = KeepaliveState::new(KeepaliveTimings::HOST, 0);
    let mut protocol = None;
    let mut subscriptions = HashSet::<String>::new();
    let mut watches = rpc::Watches::default();
    let events = host.rpc.subscribe()?;
    socket
        .set_read_timeout(Some(Duration::from_millis(35)))
        .map_err(|_| FAILED)?;
    loop {
        if protocol.is_none() && started.elapsed() >= hello_timeout {
            return Err("timeout");
        }
        if last_checked.elapsed() >= Duration::from_secs(1) {
            device(&host.root, &peer)?.ok_or(RESTRICTED)?;
            last_checked = Instant::now();
        }
        let now = started.elapsed().as_millis() as u64;
        if protocol.is_some_and(|v| v >= KEEPALIVE_VERSION) {
            match keep.poll(now) {
                KeepaliveAction::SendPing => {
                    send(&mut socket, &mut channel, json!({"type":"ping"}))?
                }
                KeepaliveAction::Silent => return Err("timeout"),
                _ => {}
            }
        }
        if protocol.is_some() {
            for event in watches.events() {
                send(
                    &mut socket,
                    &mut channel,
                    json!({"type":"event","event":event}),
                )?;
            }
            for _ in 0..64 {
                match events.try_recv() {
                    Ok(event) => {
                        if let Some(id) = event["batch"]["sessionId"].as_str()
                            && !subscriptions.contains(id)
                        {
                            continue;
                        }
                        send(
                            &mut socket,
                            &mut channel,
                            json!({"type":"event","event":event.as_ref()}),
                        )?;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return Err("event_overflow"),
                }
            }
        }
        let n = match socket.read(&mut input) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => return Err(FAILED),
        };
        let mut messages = Vec::new();
        channel
            .feed(&input[..n], |v| messages.push(v), |_| {})
            .map_err(|_| INVALID)?;
        for message in messages {
            let ChannelMessage::Json(request) = message else {
                return Err(INVALID);
            };
            keep.heard(started.elapsed().as_millis() as u64);
            if protocol.is_none() {
                let (welcome, version) = host.welcome(&request, &peer)?;
                send(&mut socket, &mut channel, welcome)?;
                protocol = Some(version);
                continue;
            }
            let response = match request["type"].as_str() {
                Some("ping") => json!({"type":"pong"}),
                Some("pong" | "ack" | "pace" | "cancel") => continue,
                Some("closing") => return Ok(()),
                Some("request") => {
                    let id = request["id"]
                        .as_u64()
                        .filter(|v| *v < 1 << 53)
                        .ok_or(INVALID)?;
                    let method = request["method"].as_str().ok_or(INVALID)?;
                    let params = &request["params"];
                    device(&host.root, &peer)?.ok_or(RESTRICTED)?;
                    let result = if matches!(method, "files.watch" | "files.unwatch") {
                        watches.update(&host.rpc, method, params)
                    } else {
                        host.rpc.dispatch(method, params)
                    };
                    match result {
                        Ok(result) => {
                            if let Some(session) = params["sessionId"].as_str() {
                                match method {
                                    "sessions.open" | "sessions.watch" => {
                                        subscriptions.insert(session.to_owned());
                                    }
                                    "sessions.unwatch" => {
                                        subscriptions.remove(session);
                                    }
                                    _ => {}
                                }
                            }
                            json!({"type":"response","id":id,"result":result})
                        }
                        Err(reason) => error(id, reason),
                    }
                }
                _ => return Err(INVALID),
            };
            send(&mut socket, &mut channel, response)?;
        }
    }
}
