//! The desktop owns the opt-in loopback ports even while there is no JS worker.
//! A connection crosses the private pipe as a one-shot rendezvous. Only after
//! the worker proves possession of the nonce do we pass the original bytes.
pub(super) mod direct;
mod http;
mod secrets;
use super::*;
use background::Loopback;
use smol::{
    Executor,
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use std::{
    io,
    net::{Ipv4Addr, Shutdown},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

const LOOPBACK: Ipv4Addr = Ipv4Addr::LOCALHOST;
const MAX_CONNECTIONS: usize = 64;
const HANDSHAKE: Duration = Duration::from_secs(10);
const STARTUP: Duration = Duration::from_secs(120);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Ports {
    port: u16,
    key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    external: Option<External>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct External {
    configured: u16,
    port: u16,
}

#[derive(Serialize)]
pub(super) struct Invitation {
    op: &'static str,
    external: bool,
    port: u16,
    nonce: String,
}

pub(super) struct Listeners {
    config: Loopback,
    ports: Ports,
    pending: Receiver<Invitation>,
    first: Option<Invitation>,
    active: Arc<AtomicUsize>,
    external_active: Arc<AtomicUsize>,
    hot: Arc<AtomicBool>,
    stop: Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
    file: secrets::BridgeFile,
}

impl Drop for Listeners {
    fn drop(&mut self) {
        self.stop.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.file.remove_if_owned();
    }
}

impl Listeners {
    pub(super) fn reconcile(
        current: &mut Option<Self>,
        path: &Path,
        config: Loopback,
    ) -> ResultOf<()> {
        if current
            .as_ref()
            .is_some_and(|l| l.config == config && !l.pending.is_closed())
        {
            return Ok(());
        }
        *current = None;
        if !config.cli && !config.external {
            return Ok(());
        }
        let bridge = bind(0)?;
        let bridge_port = port(&bridge)?;
        let http = config.http.map(bind).transpose()?;
        let external = if let (Some(listener), Some(configured)) = (&http, config.http) {
            Some(External {
                configured,
                port: port(listener)?,
            })
        } else {
            None
        };
        let key = secrets::random()?;
        let ports = Ports {
            port: bridge_port,
            key,
            external,
        };
        let (tx, pending) = bounded(MAX_CONNECTIONS);
        let (stop, stopped) = bounded(1);
        let active = Arc::new(AtomicUsize::new(0));
        let external_active = Arc::new(AtomicUsize::new(0));
        let hot = Arc::new(AtomicBool::new(false));
        let endpoint = Arc::new(Endpoint {
            profile: path.to_owned(),
            config,
            ports: ports.clone(),
            tx,
            active: active.clone(),
            external_active: external_active.clone(),
            hot: hot.clone(),
        });
        if http.is_some() {
            secrets::ensure_external_token(path)?;
        }
        let file = secrets::BridgeFile::publish(path, &ports)?;
        let worker = thread::Builder::new()
            .name("desktop-listeners".into())
            .spawn(move || {
                let executor = Executor::new();
                let clients = Arc::new(AtomicUsize::new(0));
                let listen = async {
                    let internal = serve(&executor, bridge, false, &endpoint, &clients);
                    if let Some(listener) = http {
                        smol::future::race(
                            internal,
                            serve(&executor, listener, true, &endpoint, &clients),
                        )
                        .await
                    } else {
                        internal.await
                    }
                };
                smol::block_on(executor.run(smol::future::race(listen, async {
                    let _ = stopped.recv().await;
                })));
            });
        let worker = worker.map_err(|_| {
            file.remove_if_owned();
            "listener_start_failed"
        })?;
        *current = Some(Self {
            config,
            ports,
            pending,
            first: None,
            active,
            external_active,
            hot,
            stop,
            worker: Some(worker),
            file,
        });
        Ok(())
    }

    pub(super) fn ports(&self) -> Ports {
        self.ports.clone()
    }

    pub(super) fn bound_port(&self) -> u16 {
        self.ports.port
    }

    pub(super) fn market_status(&self) -> kettu_host_core::desktop::market::MarketListenerStatus {
        kettu_host_core::desktop::market::MarketListenerStatus {
            builtin_running: !self.pending.is_closed(),
            builtin_has_error: self.pending.is_closed(),
            external_enabled: self.config.external,
            external_http_enabled: self.ports.external.is_some(),
            external_http_port: self.ports.external.as_ref().map(|e| e.port),
            external_http_error: None,
            external_active_connections: self.external_active.load(Ordering::Acquire),
        }
    }

    pub(super) fn set_hot(&self, value: bool) {
        self.hot.store(value, Ordering::Release);
    }

    pub(super) fn busy(&self) -> bool {
        self.active.load(Ordering::Acquire) != 0
    }

    pub(super) async fn wake(&mut self) -> ResultOf<()> {
        if self.first.is_none() {
            self.first = Some(self.pending.recv().await.map_err(|_| "listener_failed")?);
        }
        Ok(())
    }

    pub(super) async fn next(&mut self) -> ResultOf<Invitation> {
        self.wake().await?;
        self.first.take().ok_or("listener_failed")
    }
}

fn bind(port: u16) -> ResultOf<TcpListener> {
    smol::block_on(TcpListener::bind((LOOPBACK, port))).map_err(|_| "listener_bind_failed")
}

fn port(listener: &TcpListener) -> ResultOf<u16> {
    listener
        .local_addr()
        .map(|addr| addr.port())
        .map_err(|_| "listener_bind_failed")
}

struct Endpoint {
    profile: PathBuf,
    config: Loopback,
    ports: Ports,
    tx: Sender<Invitation>,
    active: Arc<AtomicUsize>,
    external_active: Arc<AtomicUsize>,
    hot: Arc<AtomicBool>,
}

struct Count(Arc<AtomicUsize>);

impl Count {
    fn new(value: &Arc<AtomicUsize>) -> Self {
        value.fetch_add(1, Ordering::AcqRel);
        Self(value.clone())
    }
}

impl Drop for Count {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

async fn serve(
    executor: &Executor<'_>,
    listener: TcpListener,
    external: bool,
    endpoint: &Arc<Endpoint>,
    clients: &Arc<AtomicUsize>,
) {
    loop {
        let (mut stream, addr) = match listener.accept().await {
            Ok(result) => result,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                ) =>
            {
                continue;
            }
            Err(_) => {
                endpoint.tx.close();
                return;
            }
        };
        if !addr.ip().is_loopback() || clients.load(Ordering::Acquire) >= MAX_CONNECTIONS {
            continue;
        }
        let client = Count::new(clients);
        let endpoint = endpoint.clone();
        executor
            .spawn(async move {
                let _client = client;
                let request =
                    timeout(HANDSHAKE, http::read(&mut stream, external, &endpoint)).await;
                let bytes = match request {
                    Ok(Some(bytes)) => bytes,
                    Ok(None) => return,
                    Err(error) => {
                        if error.kind() == io::ErrorKind::TimedOut {
                            let _ = http::refuse(&mut stream, 408).await;
                        }
                        return;
                    }
                };
                let _active = Count::new(&endpoint.active);
                let _external = external.then(|| Count::new(&endpoint.external_active));
                let Ok(worker) = timeout(STARTUP, rendezvous(&endpoint, external)).await else {
                    let _ = http::refuse(&mut stream, 503).await;
                    return;
                };
                // A broken connection terminates only this request. A caller may
                // already have made a change, so never replay it to a new worker.
                let _ = relay(stream, worker, bytes).await;
            })
            .detach();
    }
}

async fn timeout<T>(
    duration: Duration,
    future: impl std::future::Future<Output = io::Result<T>>,
) -> io::Result<T> {
    smol::future::race(future, async {
        smol::Timer::after(duration).await;
        Err(io::ErrorKind::TimedOut.into())
    })
    .await
}

async fn rendezvous(endpoint: &Endpoint, external: bool) -> io::Result<TcpStream> {
    let listener = TcpListener::bind((LOOPBACK, 0)).await?;
    let nonce = secrets::random().map_err(io::Error::other)?;
    let invite = Invitation {
        op: "localSocket",
        external,
        port: listener.local_addr()?.port(),
        nonce: nonce.clone(),
    };
    endpoint
        .tx
        .send(invite)
        .await
        .map_err(|_| io::ErrorKind::BrokenPipe)?;
    authenticate(listener, &nonce).await
}

async fn authenticate(listener: TcpListener, nonce: &str) -> io::Result<TcpStream> {
    loop {
        let (mut candidate, peer) = listener.accept().await?;
        if !peer.ip().is_loopback() {
            continue;
        }
        let mut bytes = [0; 43];
        if timeout(Duration::from_secs(2), candidate.read_exact(&mut bytes))
            .await
            .is_ok()
            && secrets::matches(&bytes, nonce)
        {
            return Ok(candidate);
        }
    }
}

async fn relay(client: TcpStream, mut worker: TcpStream, bytes: Vec<u8>) -> io::Result<()> {
    worker.write_all(&bytes).await?;
    let forward = async {
        smol::io::copy(client.clone(), worker.clone()).await?;
        worker.shutdown(Shutdown::Write)?;
        std::future::pending::<io::Result<()>>().await
    };
    let back = async {
        smol::io::copy(worker.clone(), client.clone()).await?;
        client.shutdown(Shutdown::Write)
    };
    smol::future::race(forward, back).await
}

#[cfg(test)]
mod tests;
