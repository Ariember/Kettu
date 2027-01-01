//! Listener-owned Noise responder. No inbound socket is ever forwarded to a
//! worker. Only confirmed device records can reach the desktop Data Lane.
use super::super::pair::{Pairing, Peer};
use super::super::relay::{Relays, Socket};
use super::super::settings::load_effective_settings;
#[cfg(all(test, windows))]
mod tests;
use super::wire::Wire;
use crate::transport::channel::{ChannelMessage, FramedChannel};
use crate::transport::session::{
    DATA_LANE_FEATURE, DATA_LANE_IDLE_MS, HelloRole, KEEPALIVE_VERSION, KeepaliveAction,
    KeepaliveState, KeepaliveTimings, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, parse_hello,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, TcpListener as Bound};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, oneshot};
use tokio::time::{sleep, timeout};

const HELLO: Duration = Duration::from_secs(10);
const MAX_CLIENTS: usize = 64;
const MAX_PER_SOURCE: usize = 8;

pub type WebResponder = fn(&Path, &[u8]) -> Result<Option<Vec<u8>>, &'static str>;

#[derive(Clone)]
pub(super) struct Web {
    pub(super) root: PathBuf,
    pub(super) serve: WebResponder,
    pub(super) slots: Arc<Semaphore>,
}

struct Live {
    device: String,
    active: Arc<AtomicBool>,
}

#[derive(Default)]
struct Clients {
    next: u64,
    sources: HashMap<IpAddr, usize>,
    live: HashMap<u64, Live>,
}

pub(in super::super) struct Host {
    name: String,
    addresses: Value,
    pair: Pairing,
    relays: Relays,
    relay_only: bool,
    clients: Mutex<Clients>,
    web: Option<Web>,
    listeners: AtomicUsize,
    changed: AtomicBool,
    stopped: AtomicBool,
}

struct Connection {
    host: Arc<Host>,
    source: IpAddr,
    id: u64,
    active: Arc<AtomicBool>,
}

impl Connection {
    fn new(host: Arc<Host>, source: IpAddr) -> Option<Self> {
        let mut clients = host.clients.lock().ok()?;
        if clients.sources.values().sum::<usize>() >= MAX_CLIENTS
            || clients.sources.get(&source).copied().unwrap_or(0) >= MAX_PER_SOURCE
        {
            return None;
        }
        let id = clients.next.checked_add(1)?;
        clients.next = id;
        *clients.sources.entry(source).or_default() += 1;
        drop(clients);
        Some(Self {
            host,
            source,
            id,
            active: Arc::new(AtomicBool::new(true)),
        })
    }

    fn online(&self, peer: &Peer) -> io::Result<()> {
        let mut clients = self
            .host
            .clients
            .lock()
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        clients.live.insert(
            self.id,
            Live {
                device: peer.id.clone(),
                active: self.active.clone(),
            },
        );
        self.host.changed.store(true, Ordering::Release);
        Ok(())
    }

    fn current(&self) -> bool {
        self.active.load(Ordering::Acquire) && !self.host.stopped.load(Ordering::Acquire)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        if let Ok(mut clients) = self.host.clients.lock() {
            if clients.live.remove(&self.id).is_some() {
                self.host.changed.store(true, Ordering::Release);
            }
            if let Some(n) = clients.sources.get_mut(&self.source) {
                *n -= 1;
                if *n == 0 {
                    clients.sources.remove(&self.source);
                }
            }
        }
    }
}

/// Owns the same authenticated responder for direct and relayed sessions.
pub struct Server {
    host: Arc<Host>,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Server {
    pub fn start(
        profile: &Path,
        name: String,
        addresses: Value,
        sockets: Vec<Bound>,
        web: Option<(PathBuf, WebResponder)>,
        direct_enabled: bool,
    ) -> Result<Self, &'static str> {
        if sockets.is_empty() == direct_enabled {
            return Err("host_start_failed");
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(16)
            .build()
            .map_err(|_| "host_start_failed")?;
        let listeners = {
            let _enter = runtime.enter();
            sockets
                .into_iter()
                .map(|s| {
                    s.set_nonblocking(true)?;
                    TcpListener::from_std(s)
                })
                .collect::<io::Result<Vec<_>>>()
                .map_err(|_| "host_start_failed")?
        };
        let host = Arc::new(Host {
            name,
            addresses,
            pair: Pairing::new(profile)?,
            relays: Relays::new(),
            relay_only: !direct_enabled,
            clients: Mutex::new(Clients::default()),
            web: web.map(|(root, serve)| Web {
                root,
                serve,
                slots: Arc::new(Semaphore::new(4)),
            }),
            listeners: AtomicUsize::new(listeners.len()),
            changed: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        });
        let (stop, stopped) = oneshot::channel();
        let owner = host.clone();
        let worker = thread::Builder::new()
            .name("desktop-direct".into())
            .spawn(move || {
                runtime.block_on(async {
                    for listener in listeners {
                        let host = owner.clone();
                        tokio::spawn(async move {
                            serve(listener, host.clone()).await;
                            host.listeners.fetch_sub(1, Ordering::AcqRel);
                            host.changed.store(true, Ordering::Release);
                        });
                    }
                    tokio::select! {
                        _ = stopped => {}
                        _ = owner.relays.serve(owner.clone()) => {}
                    }
                });
                runtime.shutdown_timeout(Duration::from_millis(500));
            })
            .map_err(|_| "host_start_failed")?;
        Ok(Self {
            host,
            stop: Some(stop),
            worker: Some(worker),
        })
    }

    pub fn listening(&self) -> bool {
        (self.host.relay_only || self.host.listeners.load(Ordering::Acquire) != 0)
            && !self.host.stopped.load(Ordering::Acquire)
            && self.worker.as_ref().is_some_and(|w| !w.is_finished())
    }

    pub(crate) fn pair(&self) -> &Pairing {
        &self.host.pair
    }

    pub(in super::super) fn relays(&self) -> &Relays {
        &self.host.relays
    }

    pub fn refresh_relays(&self, profile: &Path, raw: &Value, signing_out: bool) {
        if signing_out {
            self.host.relays.stop();
            self.host.changed.store(true, Ordering::Release);
            return;
        }
        match load_effective_settings(profile, raw) {
            Ok(settings) => self.host.relays.configure(profile, &settings),
            Err(reason) => {
                self.host.relays.stop();
                eprintln!("Could not apply relay settings ({reason})");
            }
        }
    }

    pub fn changed(&self) -> bool {
        self.host.pair.poll()
            | self.host.relays.changed()
            | self.host.changed.swap(false, Ordering::AcqRel)
    }

    pub(crate) fn online(&self) -> HashSet<String> {
        self.host
            .clients
            .lock()
            .map(|clients| {
                clients
                    .live
                    .values()
                    .filter(|c| c.active.load(Ordering::Acquire))
                    .map(|c| c.device.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn disconnect(&self, device: &str) -> Result<(), &'static str> {
        let clients = self.host.clients.lock().map_err(|_| "request_failed")?;
        for conn in clients.live.values().filter(|c| c.device == device) {
            conn.active.store(false, Ordering::Release);
        }
        self.host.changed.store(true, Ordering::Release);
        Ok(())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.host.stopped.store(true, Ordering::Release);
        self.host.pair.stop();
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn serve(listener: TcpListener, host: Arc<Host>) {
    loop {
        let (socket, address) = match listener.accept().await {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                ) =>
            {
                continue;
            }
            Err(_) => break,
            Ok(accepted) => accepted,
        };
        if let Some(conn) = Connection::new(host.clone(), address.ip()) {
            tokio::spawn(async move {
                // Peer-controlled framing failures close only this socket.
                let _ = session(conn, Wire::Socket(socket)).await;
            });
        }
    }
}

fn decode(channel: &mut FramedChannel, bytes: &[u8]) -> io::Result<Vec<ChannelMessage>> {
    let mut incoming = Vec::new();
    channel
        .feed(bytes, |message| incoming.push(message), |_| {})
        .map_err(|_| io::ErrorKind::InvalidData)?;
    Ok(incoming)
}

impl Host {
    pub(in super::super) async fn accept_relay(self: Arc<Self>, socket: Box<Socket>) {
        let Ok(remote) = socket.get_ref().get_ref().peer_addr() else {
            return;
        };
        if let Some(conn) = Connection::new(self, remote.ip()) {
            // A relay authenticates the host, never the connecting device.
            let _ = session(
                conn,
                Wire::WebSocket {
                    socket,
                    relayed: true,
                },
            )
            .await;
        }
    }
}

async fn session(conn: Connection, incoming: Wire) -> io::Result<()> {
    let host = &conn.host;
    let mut buffer = vec![0; u16::MAX as usize + 2];
    let opened = timeout(HELLO, async {
        let mut wire = match incoming {
            Wire::Socket(socket) => {
                let Some(wire) = Wire::accept(socket, host.web.clone()).await? else {
                    return Ok::<_, io::Error>(None);
                };
                wire
            }
            other => other,
        };
        let first = wire.first().await?;
        let pair = host.pair.clone();
        let (answer, mut channel, attempt) =
            tokio::task::spawn_blocking(move || pair.respond(&first))
                .await
                .map_err(io::Error::other)?
                .map_err(|_| io::ErrorKind::PermissionDenied)?;
        wire.answer(answer).await?;
        loop {
            let n = wire.read(&mut buffer).await?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let mut messages = decode(&mut channel, &buffer[..n])?;
            if messages.is_empty() {
                continue;
            }
            if messages.len() != 1 || channel.has_pending_input() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let Some(ChannelMessage::Json(value)) = messages.pop() else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            return Ok(Some((wire, channel, attempt, value)));
        }
    })
    .await
    .map_err(|_| io::ErrorKind::TimedOut)??;
    let Some((mut wire, mut channel, mut attempt, raw)) = opened else {
        return Ok(());
    };

    let hello = parse_hello(&raw).ok_or(io::ErrorKind::InvalidData)?;
    if hello.protocol.min > PROTOCOL_VERSION
        || hello.protocol.max < MIN_PROTOCOL_VERSION
        || hello.standby.is_some()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let version = hello.protocol.max.min(PROTOCOL_VERSION);
    let data = hello.role == Some(HelloRole::Data);
    let pending_since = Instant::now();
    let raw = Arc::new(raw);
    let peer = loop {
        let request = raw.clone();
        let (pending, decision) = tokio::task::spawn_blocking(move || {
            let result = attempt.hello(&request);
            (attempt, result)
        })
        .await
        .map_err(io::Error::other)?;
        attempt = pending;
        match decision {
            Ok(Some(peer)) => break peer,
            Err(code) => {
                let reason = match code {
                    "other_account" | "removed" | "rejected" => code,
                    _ => "invalid",
                };
                wire.send(
                    &mut channel,
                    ChannelMessage::Json(json!({"type":"closing","reason":reason})),
                )
                .await?;
                return Ok(());
            }
            Ok(None) if pending_since.elapsed() < Duration::from_secs(300) => {
                // A dropped socket releases its exact pending confirmation.
                tokio::select! {
                    _ = sleep(Duration::from_millis(50)) => {},
                    _ = wire.read(&mut buffer) => return Err(io::ErrorKind::InvalidData.into()),
                }
            }
            Ok(None) => return Err(io::ErrorKind::TimedOut.into()),
        }
    };
    drop(attempt);
    if peer.is_data() != data || peer.protocol() != version {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    conn.online(&peer)?;
    if !conn.current() || !still_authorized(host, &peer).await? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let platform = if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let mut welcome = json!({
        "type":"welcome", "protocol":version,
        "host":{"name":host.name, "platform":platform, "version":env!("CARGO_PKG_VERSION")},
        "features":[DATA_LANE_FEATURE], "role":"owner", "terminal":false,
        "device":{"id":peer.id,"name":peer.name},
        "addresses":if data { json!([]) } else { host.addresses.clone() },
    });
    if !data && let Some(route) = host.relays.route() {
        welcome["relay"] = route.welcome();
    }
    wire.send(&mut channel, ChannelMessage::Json(welcome))
        .await?;
    let started = Instant::now();
    let mut checked = started;
    let mut keep = KeepaliveState::new(KeepaliveTimings::HOST, 0);
    while conn.current() {
        let now = started.elapsed().as_millis() as u64;
        if checked.elapsed() >= Duration::from_secs(1) {
            if !still_authorized(host, &peer).await? {
                break;
            }
            checked = Instant::now();
        }
        if data && now >= DATA_LANE_IDLE_MS {
            break;
        }
        if version >= KEEPALIVE_VERSION {
            match keep.poll(now) {
                KeepaliveAction::SendPing => {
                    wire.send(&mut channel, ChannelMessage::Json(json!({"type":"ping"})))
                        .await?
                }
                KeepaliveAction::Silent => break,
                _ => {}
            }
        }
        let size = tokio::select! {
            n = wire.read(&mut buffer) => n?,
            _ = sleep(Duration::from_millis(250)) => continue,
        };
        if size == 0 {
            break;
        }
        for msg in decode(&mut channel, &buffer[..size])? {
            if !conn.current() {
                return Ok(());
            }
            keep.heard(started.elapsed().as_millis() as u64);
            if let ChannelMessage::Json(value) = &msg {
                match value["type"].as_str() {
                    Some("ping") => {
                        wire.send(&mut channel, ChannelMessage::Json(json!({"type":"pong"})))
                            .await?;
                        continue;
                    }
                    Some("pong") => continue,
                    Some("closing") => return Ok(()),
                    _ => {}
                }
            }
            let reply = if data {
                if let ChannelMessage::Json(value) = &msg
                    && value["type"] == "lane.open"
                {
                    if !still_authorized(host, &peer).await? {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                    Some(ChannelMessage::Json(json!({
                        "type": "lane.ack",
                        "stream": value["stream"],
                        "ok": false,
                        "error": { "code": "restricted", "message": "Data lane unavailable" }
                    })))
                } else {
                    None
                }
            } else {
                control_reply(msg)?
            };
            if let Some(reply) = reply {
                if !conn.current() {
                    return Ok(());
                }
                wire.send(&mut channel, reply).await?;
            }
        }
    }
    Ok(())
}

async fn still_authorized(host: &Host, peer: &Peer) -> io::Result<bool> {
    let pair = host.pair.clone();
    let peer = peer.clone();
    tokio::task::spawn_blocking(move || pair.allowed(&peer))
        .await
        .map_err(io::Error::other)
}

fn control_reply(msg: ChannelMessage) -> io::Result<Option<ChannelMessage>> {
    let ChannelMessage::Json(request) = msg else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    if matches!(request["type"].as_str(), Some("ack" | "pace")) {
        return Ok(None);
    }
    if request["type"] != "request" || !request["method"].is_string() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let id = request["id"]
        .as_u64()
        .filter(|n| *n < 1 << 53)
        .ok_or(io::ErrorKind::InvalidData)?;
    let reply = json!({"type":"error","id":id,"error":{"code":"restricted","message":"Unsupported request"}});
    Ok(Some(ChannelMessage::Json(reply)))
}
