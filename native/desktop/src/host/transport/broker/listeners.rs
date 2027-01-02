//! The desktop owns the opt-in loopback ports even while there is no JS worker.
//! A connection crosses the private pipe as a one-shot rendezvous. Only after
//! the worker proves possession of the nonce do we pass the original bytes.
pub(super) mod cli;
pub(super) mod direct;
mod external;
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
    native_only: bool,
    ports: Ports,
    cli: Option<Arc<std::sync::Mutex<Sender<Next>>>>,
    pending: Receiver<Invitation>,
    first: Option<Invitation>,
    active: Arc<AtomicUsize>,
    external_active: Arc<AtomicUsize>,
    native_external: Option<Arc<external::Gateway>>,
    hot: Arc<AtomicBool>,
    stop: Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
    file: secrets::BridgeFile,
}

impl Drop for Listeners {
    fn drop(&mut self) {
        if let Some(gateway) = &self.native_external {
            gateway.close()
        }
        self.stop.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.file.remove_if_owned();
    }
}

impl Listeners {
    pub(super) fn market_request(
        current: &mut Option<Self>,
        path: &Path,
        local: &mut Local,
        data: &Value,
    ) -> ResultOf<Value> {
        use kettu_host_core::desktop::market;
        let action = data["action"].as_str().ok_or("invalid_request")?;
        let read = || {
            market::service_with_context(
                path,
                &local.raw,
                &json!({"action":"externalMcpStatus"}),
                || current.as_ref().map(Self::market_status),
            )
        };
        let (status, _) = read()?;
        if action != "retryBuiltinMcp"
            && status[if action == "updateCliAgents" {
                "canEditCli"
            } else {
                "canEdit"
            }] != true
        {
            return Err("operation_restricted");
        }
        if matches!(action, "updateExternalMcp" | "updateCliAgents") {
            market::service_with_context(path, &local.raw, data, || {
                current.as_ref().map(Self::market_status)
            })?;
            let (raw, settings) = settings::load_settings(path, local.system_zh, local.launch_zh)?;
            local.raw = raw;
            local.settings = settings;
            local.reschedule(path);
        } else {
            if data.as_object().is_none_or(|o| o.len() != 1) {
                return Err("unexpected_field");
            }
            match action {
                "rotateExternalToken" => {
                    secrets::rotate_external_token(path)?;
                    *current = None;
                }
                "retryBuiltinMcp" => {
                    if current.as_ref().is_some_and(|l| {
                        l.market_status().external_http_error.is_some()
                            || !l.market_status().builtin_running
                    }) {
                        *current = None;
                    }
                }
                _ => return Err("invalid_request"),
            }
        }
        let config = Loopback::from_profile(&local.raw)?;
        Self::reconcile_with_dispatch(
            current,
            path,
            config,
            !cfg!(feature = "compat-host"),
            Some(local.turns.wake.clone()),
        )?;
        local.listener_status = current.as_ref().map(Self::market_status);
        let (mut reply, _) = market::service_with_context(
            path,
            &local.raw,
            &json!({"action":"externalMcpStatus"}),
            || local.listener_status.clone(),
        )?;
        reply["action"] = json!(action);
        Ok(reply)
    }

    #[cfg(test)]
    pub(super) fn reconcile(
        current: &mut Option<Self>,
        path: &Path,
        config: Loopback,
        native_only: bool,
    ) -> ResultOf<()> {
        Self::reconcile_with_dispatch(current, path, config, native_only, None)
    }

    pub(super) fn reconcile_with_dispatch(
        current: &mut Option<Self>,
        path: &Path,
        config: Loopback,
        native_only: bool,
        cli: Option<Sender<Next>>,
    ) -> ResultOf<()> {
        if current.as_ref().is_some_and(|l| {
            l.config == config
                && l.native_only == native_only
                && !l.pending.is_closed()
                && l.cli.is_some() == cli.is_some()
        }) {
            // A compatibility worker can return ownership to a new broker
            // loop. Preserve the port and credentials but replace its sender.
            if let (Some(dispatch), Some(wake)) =
                (current.as_ref().and_then(|l| l.cli.as_ref()), cli)
            {
                let mut previous = dispatch.lock().map_err(|_| "listener_start_failed")?;
                if previous.is_closed() {
                    *previous = wake;
                }
            }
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
        let native_external =
            (native_only && config.external).then(|| Arc::new(external::Gateway::default()));
        let cli = cli.map(|wake| Arc::new(std::sync::Mutex::new(wake)));
        let endpoint = Arc::new(Endpoint {
            profile: path.to_owned(),
            cli: cli.clone(),
            native_only,
            config,
            ports: ports.clone(),
            tx,
            active: active.clone(),
            external_active: external_active.clone(),
            native_external: native_external.clone(),
            hot: hot.clone(),
        });
        if http.is_some() {
            secrets::ensure_external_token(path)?;
        }
        let file = secrets::BridgeFile::publish(path, &ports)?;
        let worker = thread::Builder::new()
            .name("desktop-listeners".into())
            .spawn(move || {
                if let Some(gateway) = &endpoint.native_external {
                    gateway.initialize(&endpoint.profile, &endpoint.ports);
                }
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
            native_only,
            ports,
            cli,
            pending,
            first: None,
            active,
            external_active,
            native_external,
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
        let available = !self.pending.is_closed();
        let native = self.native_external.as_ref();
        let error = if !available {
            Some("listener_failed")
        } else if native.is_some_and(|g| g.http_failed()) {
            Some("External MCP authorization or catalog unavailable.")
        } else {
            None
        };
        let failed = !available || native.is_some_and(|g| g.failed());
        kettu_host_core::desktop::market::MarketListenerStatus {
            builtin_running: available && (!self.native_only || native.is_some() && !failed),
            builtin_has_error: failed,
            external_enabled: self.config.external,
            external_http_enabled: self.ports.external.is_some() && error.is_none(),
            // Remote forwarding must keep excluding the bound port even when
            // an authorization error temporarily prevents serving requests.
            external_http_port: self.ports.external.as_ref().map(|e| e.port),
            external_http_error: error.map(str::to_owned),
            external_active_connections: self.external_active.load(Ordering::Acquire)
                + native.map_or(0, |g| g.sessions()),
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
    cli: Option<Arc<std::sync::Mutex<Sender<Next>>>>,
    native_only: bool,
    config: Loopback,
    ports: Ports,
    tx: Sender<Invitation>,
    active: Arc<AtomicUsize>,
    external_active: Arc<AtomicUsize>,
    native_external: Option<Arc<external::Gateway>>,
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
                    Ok(Some(http::Incoming::Forward(bytes))) => bytes,
                    Ok(Some(http::Incoming::Cli(data))) => {
                        let Some(wake) = endpoint
                            .cli
                            .as_ref()
                            .and_then(|slot| slot.lock().ok().map(|s| s.clone()))
                        else {
                            let _ = http::refuse(&mut stream, 503).await;
                            return;
                        };
                        // Long CLI waits are not part of the handshake deadline.
                        let _active = Count::new(&endpoint.active);
                        let (status, response) = cli::request(&wake, data).await;
                        let _ = http::reply(&mut stream, status, &response).await;
                        return;
                    }
                    Ok(None) => return,
                    Err(error) => {
                        if error.kind() == io::ErrorKind::TimedOut {
                            let _ = http::refuse(&mut stream, 408).await;
                        }
                        return;
                    }
                };
                let _active = Count::new(&endpoint.active);
                // While an account worker owns the profile, it also serves CLI
                // requests. Keep existing MCP sessions on the native gateway.
                let worker_cli = !external
                    && bytes.starts_with(b"POST /cli/agents")
                    && endpoint.hot.load(Ordering::Acquire);
                if endpoint.native_only && !worker_cli {
                    if external
                        && let (Some(gateway), Some(port)) =
                            (&endpoint.native_external, &endpoint.ports.external)
                    {
                        gateway.handle(stream, bytes, &endpoint.profile, port).await;
                        return;
                    }
                    if !external && bytes.starts_with(b"GET /bridge/") {
                        let Some(gateway) = &endpoint.native_external else {
                            let _ = http::refuse(&mut stream, 403).await;
                            return;
                        };
                        let offset = match http::stdio_offset(&bytes) {
                            Ok(offset) => offset,
                            Err(code) => {
                                let _ = http::refuse(&mut stream, code).await;
                                return;
                            }
                        };
                        gateway.bridge(stream, &bytes[offset..], &endpoint).await;
                        return;
                    }
                    let _ = http::refuse(&mut stream, 503).await;
                    return;
                }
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
