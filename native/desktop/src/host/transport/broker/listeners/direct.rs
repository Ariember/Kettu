//! Public TCP traffic only crosses the private bootstrap pipe as an
//! authenticated invitation. The live listener performs its normal Noise or
//! web handshake with the original peer identity and the exact bytes read.
use super::*;
use kettu_host_core::desktop::hosting::direct::{self, BindFailure, BindReason, Interface, Plan};
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;

pub(in super::super) struct Direct {
    plan: Plan,
    web: Option<Arc<WebRoot>>,
    interfaces: Vec<Interface>,
    pub(in super::super) status: Option<Value>,
    sharing: Option<SharingResume>,
    accepted: Vec<Accepted>,
    running: Option<Running>,
}

struct WebRoot {
    path: PathBuf,
    reads: smol::lock::Semaphore,
}

struct Running {
    pending: Receiver<Accepted>,
    stop: Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Accepted {
    stream: TcpStream,
    peer: IpAddr,
    local: IpAddr,
    bytes: Vec<u8>,
}

#[derive(Serialize)]
pub(in super::super) struct Handoff {
    port: u16,
    connections: Vec<ConnectionInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sharing: Option<SharingResume>,
}

#[derive(Serialize)]
struct SharingResume {
    revision: u64,
    sha256: String,
}

#[derive(Serialize)]
struct ConnectionInfo {
    port: u16,
    nonce: String,
    peer: IpAddr,
    local: IpAddr,
}

pub(in super::super) fn interfaces() -> ResultOf<Vec<Interface>> {
    Ok(if_addrs::get_if_addrs()
        .map_err(|_| "request_failed")?
        .into_iter()
        .filter(|i| i.is_oper_up() || i.is_loopback())
        .map(|i| Interface {
            address: i.ip(),
            internal: i.is_loopback(),
            name: i.name,
        })
        .collect())
}

fn bind_addr(addr: SocketAddr) -> io::Result<TcpListener> {
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    if addr.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    socket.listen(128)?;
    TcpListener::try_from(std::net::TcpListener::from(socket))
}

impl Direct {
    pub(in super::super) fn enabled(raw: &Value) -> bool {
        raw.get("hosting")
            .or_else(|| raw.get("remote"))
            .is_some_and(|v| v.get("enabled").is_some_and(|b| b != false))
    }

    pub(in super::super) fn plan(profile: &Path, raw: &Value) -> ResultOf<Option<Self>> {
        if !Self::enabled(raw) {
            return Ok(None);
        }
        let interfaces = interfaces()?;
        Ok(direct::plan(profile, raw, &interfaces)?.map(|plan| Self {
            plan,
            interfaces,
            web: None,
            status: None,
            sharing: None,
            accepted: Vec::new(),
            running: None,
        }))
    }

    pub(in super::super) fn set_web_root(&mut self, root: Option<PathBuf>) {
        self.web = root.filter(|_| self.plan.web).map(|path| {
            Arc::new(WebRoot {
                path,
                reads: smol::lock::Semaphore::new(4),
            })
        });
    }

    pub(in super::super) fn bound_port(&self) -> u16 {
        self.plan.port
    }

    pub(in super::super) fn sharing_revision(
        &mut self,
        revision: u64,
        verified_start: Option<&str>,
    ) {
        if let Some(sha256) = verified_start {
            self.sharing = Some(SharingResume {
                revision,
                sha256: sha256.into(),
            });
        } else if let Some(transfer) = &mut self.sharing {
            // A later stop or status can overtake a pending transfer. Invalidate
            // the old confirmation even if a worker has not started yet.
            transfer.revision = revision;
        }
    }

    pub(in super::super) fn start(&mut self, wake: Sender<Next>) -> ResultOf<()> {
        let mut sockets = Vec::new();
        let mut bound = Vec::new();
        let mut failures = Vec::new();
        for &addr in &self.plan.bind {
            match bind_addr(addr) {
                Ok(listener) => {
                    bound.push(listener.local_addr().map_err(|_| "listener_bind_failed")?);
                    sockets.push(listener);
                }
                Err(e) => failures.push(BindFailure {
                    addr,
                    reason: BindReason::from_io_error(&e),
                }),
            }
        }
        self.status = Some(self.plan.status(&bound, &failures, &self.interfaces)?);
        if sockets.is_empty() {
            return if failures.is_empty() {
                Ok(())
            } else {
                Err("listener_bind_failed")
            };
        }
        let (stop, stopped) = bounded(1);
        let (incoming, pending) = bounded(MAX_CONNECTIONS);
        let web = self.web.clone();
        let worker = thread::Builder::new()
            .name("desktop-direct".into())
            .spawn(move || {
                let executor = Arc::new(Executor::new());
                let clients = Arc::new(Mutex::new(HashMap::new()));
                for socket in sockets {
                    let wake = wake.clone();
                    let task = listen(
                        Arc::downgrade(&executor),
                        socket,
                        incoming.clone(),
                        clients.clone(),
                        web.clone(),
                        wake.clone(),
                    );
                    executor
                        .spawn(async move {
                            if task.await.is_err() {
                                let _ = wake.try_send(Next::Activate);
                            }
                        })
                        .detach();
                }
                smol::block_on(executor.run(stopped.recv())).ok();
            })
            .map_err(|_| "listener_start_failed")?;
        self.running = Some(Running {
            pending,
            stop,
            worker: Some(worker),
        });
        Ok(())
    }

    pub(in super::super) fn persist_port(&self, profile: &Path, raw: &Value) -> ResultOf<bool> {
        if self.running.is_none() {
            return Ok(false);
        }
        self.plan.persist_bound_port(profile, raw)
    }

    pub(in super::super) fn handoff(
        mut self,
        relays: &mut Vec<smol::Task<()>>,
    ) -> ResultOf<Handoff> {
        if let Some(running) = self.running.take() {
            let pending = running.pending.clone();
            drop(running);
            while let Ok(accepted) = pending.try_recv() {
                self.accepted.push(accepted);
            }
        }
        let mut connections = Vec::new();
        for accepted in self.accepted {
            let listener = bind(0)?;
            let nonce = secrets::random()?;
            connections.push(ConnectionInfo {
                port: port(&listener)?,
                nonce: nonce.clone(),
                peer: accepted.peer,
                local: accepted.local,
            });
            relays.push(smol::spawn(async move {
                if let Ok(worker) = timeout(STARTUP, authenticate(listener, &nonce)).await {
                    let _ = relay(accepted.stream, worker, accepted.bytes).await;
                }
            }));
        }
        Ok(Handoff {
            port: self.plan.port,
            connections,
            sharing: self.sharing,
        })
    }
}

type Sources = Arc<Mutex<HashMap<IpAddr, usize>>>;

async fn listen(
    executor: std::sync::Weak<Executor<'static>>,
    listener: TcpListener,
    pending: Sender<Accepted>,
    sources: Sources,
    web: Option<Arc<WebRoot>>,
    wake: Sender<Next>,
) -> io::Result<()> {
    loop {
        let (mut stream, addr) = match listener.accept().await {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                ) =>
            {
                continue;
            }
            result => result?,
        };
        let peer = addr.ip();
        let Ok(local) = stream.local_addr() else {
            continue;
        };
        {
            let mut counts = sources.lock().map_err(|_| io::ErrorKind::BrokenPipe)?;
            if counts.values().sum::<usize>() >= MAX_CONNECTIONS
                || counts.get(&peer).copied().unwrap_or(0) >= 8
            {
                continue;
            }
            *counts.entry(peer).or_default() += 1;
        }
        let (clients, pending, wake) = (sources.clone(), pending.clone(), wake.clone());
        let web = web.clone();
        let Some(executor) = executor.upgrade() else {
            return Ok(());
        };
        executor
            .spawn(async move {
                let read = timeout(HANDSHAKE, preface(&mut stream, web)).await;
                if let Ok(mut counts) = clients.lock()
                    && let Some(n) = counts.get_mut(&peer)
                {
                    *n -= 1;
                    if *n == 0 {
                        counts.remove(&peer);
                    }
                }
                if let Ok(Some(bytes)) = read
                    && pending
                        .try_send(Accepted {
                            stream,
                            peer,
                            local: local.ip(),
                            bytes,
                        })
                        .is_ok()
                {
                    let _ = wake.try_send(Next::Activate);
                }
            })
            .detach();
    }
}

async fn preface(stream: &mut TcpStream, web: Option<Arc<WebRoot>>) -> io::Result<Option<Vec<u8>>> {
    let mut prefix = [0; 2];
    stream.read_exact(&mut prefix).await?;
    if prefix[0].is_ascii_uppercase() {
        let root = web.ok_or(io::ErrorKind::PermissionDenied)?;
        return web_request(stream, root, prefix).await;
    }
    // A Noise IK message carries an ephemeral public key, the encrypted
    // static public key and the authenticated payload. Ignore incomplete
    // frames without reserving a live handshake slot or waking the worker.
    let length = u16::from_be_bytes(prefix) as usize;
    if length < 96 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length + 2];
    bytes[..2].copy_from_slice(&prefix);
    stream.read_exact(&mut bytes[2..]).await?;
    Ok(Some(bytes))
}

async fn web_request(
    stream: &mut TcpStream,
    web: Arc<WebRoot>,
    prefix: [u8; 2],
) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = prefix.to_vec();
    let mut chunk = [0; 2048];
    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(None);
        }
        let start = bytes.len().saturating_sub(3);
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() > 16 * 1024 {
            stream.write_all(b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await?;
            return Ok(None);
        }
        if bytes[start..].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let _slot = web.reads.acquire().await;
    let path = web.path.clone();
    let (bytes, result) = smol::unblock(move || {
        let response = web_response(&path, &bytes);
        (bytes, response)
    })
    .await;
    let reply = match result {
        Ok(None) => return Ok(Some(bytes)),
        Ok(Some(reply)) => reply,
        Err("invalid_request") => {
            b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".to_vec()
        }
        Err(_) => {
            b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                .to_vec()
        }
    };
    stream.write_all(&reply).await?;
    Ok(None)
}

fn web_response(root: &Path, bytes: &[u8]) -> ResultOf<Option<Vec<u8>>> {
    let mut headers = [httparse::EMPTY_HEADER; 100];
    let mut head = httparse::Request::new(&mut headers);
    if !matches!(head.parse(bytes), Ok(httparse::Status::Complete(_))) {
        return Err("invalid_request");
    }
    let method = head.method.ok_or("invalid_request")?;
    let target = head.path.ok_or("invalid_request")?;
    let fields = head
        .headers
        .iter()
        .map(|h| {
            Ok((
                h.name,
                std::str::from_utf8(h.value).map_err(|_| "invalid_request")?,
            ))
        })
        .collect::<ResultOf<Vec<_>>>()?;
    let hosts = fields
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("host"))
        .count();
    if hosts > 1 || (head.version == Some(1) && hosts != 1) {
        return Err("invalid_request");
    }
    direct::web::serve(root, method, target, &fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream as Client;

    fn profile() -> (tempfile::TempDir, u16, Value) {
        let temp = tempfile::tempdir().unwrap();
        let port = std::net::TcpListener::bind((LOOPBACK, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let settings = json!({
            "version":1,"cloud":{"enabled":false},
            "hosting":{"enabled":true,"direct":{"enabled":true,"web":false,
                "listen":[{"address":"127.0.0.1"}],"port":port}}
        });
        (temp, port, settings)
    }

    #[test]
    fn direct_handoff_preserves_preface_and_requires_the_nonce() {
        let (temp, port, raw) = profile();
        let mut direct = Direct::plan(temp.path(), &raw).unwrap().unwrap();
        let (wake, changed) = bounded(3);
        direct.start(wake).unwrap();
        assert_eq!(direct.status.as_ref().unwrap()["on"], json!(["127.0.0.1"]));
        let mut invalid = Client::connect((LOOPBACK, port)).unwrap();
        invalid
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        invalid.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
        let mut response = [0; 16];
        assert!(!matches!(invalid.read(&mut response),Ok(n) if n != 0));
        assert!(changed.is_empty());
        let mut peer = Client::connect((LOOPBACK, port)).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut frame = vec![0; 98];
        frame[1] = 96;
        peer.write_all(&frame).unwrap();
        assert!(matches!(
            smol::block_on(timeout(Duration::from_secs(5), async {
                changed.recv().await.map_err(io::Error::other)
            })),
            Ok(Next::Activate)
        ));
        let mut relays = Vec::new();
        let grant = direct.handoff(&mut relays).unwrap();
        assert_eq!(grant.port, port);
        assert_eq!(grant.connections.len(), 1);
        let invite = &grant.connections[0];
        assert_eq!(invite.peer, LOOPBACK);
        assert_eq!(invite.local, LOOPBACK);
        let mut untrusted = Client::connect((LOOPBACK, invite.port)).unwrap();
        untrusted
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        untrusted.write_all(&[b'x'; 43]).unwrap();
        assert!(!matches!(untrusted.read(&mut response), Ok(n) if n>0));
        let mut worker = Client::connect((LOOPBACK, invite.port)).unwrap();
        worker
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        worker.write_all(invite.nonce.as_bytes()).unwrap();
        let mut prefix = vec![0; 98];
        worker.read_exact(&mut prefix).unwrap();
        assert_eq!(prefix, frame);
        worker.write_all(b"ack").unwrap();
        peer.read_exact(&mut response[..3]).unwrap();
        assert_eq!(&response[..3], b"ack");
    }

    #[test]
    fn scoped_web_files_and_invalid_requests_do_not_activate_a_worker() {
        let (temp, port, mut raw) = profile();
        raw["hosting"]["direct"]["web"] = json!(true);
        let root = temp.path().join("web");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(
            root.join("index.html"),
            b"<!DOCTYPE html><title>Web client</title>",
        )
        .unwrap();
        let (wake, pending) = bounded(4);
        let mut listener = Direct::plan(temp.path(), &raw).unwrap().unwrap();
        listener.set_web_root(Some(root));
        listener.start(wake).unwrap();
        for (method, headers, status) in [
            ("GET", "Host: localhost", "200"),
            ("HEAD", "Host: localhost", "200"),
            ("GET", "Host: localhost\r\nHost: other", "400"),
        ] {
            let mut socket = Client::connect((LOOPBACK, port)).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            write!(socket, "{method} / HTTP/1.1\r\n{headers}\r\n\r\n").unwrap();
            let mut reply = String::new();
            socket.read_to_string(&mut reply).unwrap();
            assert!(reply.starts_with(&format!("HTTP/1.1 {status}")));
            assert_eq!(
                reply.contains("<title>Web client</title>"),
                method == "GET" && status == "200"
            );
            if status == "200" {
                assert!(
                    reply
                        .to_ascii_lowercase()
                        .contains("content-security-policy:")
                );
            }
        }
        assert!(pending.is_empty());
    }

    #[test]
    #[ignore = "hands an actual LAN WebSocket upgrade to the development host"]
    fn web_channel_keeps_the_first_upgrade_across_the_worker_handoff() {
        use crate::host::transport::broker::tests::{cold, finish, receive};
        let (temp, port, mut raw) = profile();
        raw["hosting"]["direct"]["web"] = json!(true);
        let path = resolve_profile(Some(temp.path()), false).unwrap();
        let lock = ProfileLock::acquire(&path).unwrap();
        std::fs::write(path.join("settings.json"), raw.to_string()).unwrap();
        lock.release().unwrap();
        let connection = cold(temp.path());
        let mut socket = Client::connect((LOOPBACK, port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(120)))
            .unwrap();
        write!(socket, "GET /channel HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").unwrap();
        loop {
            match receive(&connection, 120) {
                Update::Catalog { .. } => break,
                Update::Error { error, .. } => panic!("Worker failed: {error}"),
                _ => {}
            }
        }
        let mut response = [0u8; 12];
        let received = socket.read_exact(&mut response);
        drop(socket);
        finish(connection);
        received.unwrap();
        assert_eq!(&response, b"HTTP/1.1 101");
        assert!(Client::connect((LOOPBACK, port)).is_err());
    }

    #[test]
    fn direct_status_tracks_a_scoped_listener_and_closes_with_the_broker() {
        use crate::host::transport::broker::{
            integration::ask,
            tests::{cold, finish},
        };
        let (temp, port, raw) = profile();
        let path = resolve_profile(Some(temp.path()), false).unwrap();
        let lock = ProfileLock::acquire(&path).unwrap();
        std::fs::write(path.join("settings.json"), raw.to_string()).unwrap();
        lock.release().unwrap();
        let connection = cold(temp.path());
        let status = ask(&connection, "hosting", 3, json!({"action":"status"}), false).unwrap();
        assert_eq!(status["enabled"], true);
        assert_eq!(status["state"], "listening");
        assert_eq!(status["port"], port);
        assert_eq!(status["listenOn"], json!(["127.0.0.1"]));
        let mut client = Client::connect((LOOPBACK, port)).unwrap();
        client.write_all(&[0, 2, 1, 2]).unwrap();
        drop(client);
        let again = ask(&connection, "hosting", 4, json!({"action":"status"}), false).unwrap();
        assert_eq!(again["port"], port);
        finish(connection);
        assert!(Client::connect((LOOPBACK, port)).is_err());
    }
}
