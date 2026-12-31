use std::convert::Infallible;
use std::env;
use std::io::{self, Read};
use std::net::SocketAddr;
use std::pin::Pin;
use std::process::ExitCode;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder as AutoBuilder;
use hyper_util::server::graceful::GracefulShutdown;
use tokio::io::{AsyncRead, BufReader, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use kettu_protocol_bridge::control::{
    BridgeOutMessage, ControlWriter, LeaseStore, run_control_loop,
};
use kettu_protocol_bridge::proxy::TransportPool;
use kettu_protocol_bridge::server::BridgeServer;
use kettu_protocol_bridge::{
    BRIDGE_VERSION, is_addr_in_use, is_bind_permission_denied, is_loopback_listen_host,
};

struct CliArgs {
    show_version: bool,
    host: String,
    port: u16,
}

fn parse_args(args: &[String]) -> Result<CliArgs, String> {
    let mut show_version = false;
    let mut host = "127.0.0.1".to_owned();
    let mut port_val: i64 = 0;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--version" || arg == "-version" {
            show_version = true;
            i += 1;
            continue;
        }
        if let Some(val) = arg
            .strip_prefix("--version=")
            .or_else(|| arg.strip_prefix("-version="))
        {
            show_version = match val.to_ascii_lowercase().as_str() {
                "1" | "t" | "true" => true,
                "0" | "f" | "false" => false,
                _ => return Err(format!("invalid boolean value {val:?} for -version")),
            };
            i += 1;
            continue;
        }
        if arg == "--host" || arg == "-host" {
            let next = args
                .get(i + 1)
                .ok_or_else(|| format!("flag needs an argument: {arg}"))?;
            host = next.clone();
            i += 2;
            continue;
        }
        if let Some(val) = arg
            .strip_prefix("--host=")
            .or_else(|| arg.strip_prefix("-host="))
        {
            host = val.to_owned();
            i += 1;
            continue;
        }
        if arg == "--port" || arg == "-port" {
            let next = args
                .get(i + 1)
                .ok_or_else(|| format!("flag needs an argument: {arg}"))?;
            port_val = next
                .parse::<i64>()
                .map_err(|_| format!("invalid value {next:?} for flag -port"))?;
            i += 2;
            continue;
        }
        if let Some(val) = arg
            .strip_prefix("--port=")
            .or_else(|| arg.strip_prefix("-port="))
        {
            port_val = val
                .parse::<i64>()
                .map_err(|_| format!("invalid value {val:?} for flag -port"))?;
            i += 1;
            continue;
        }
        return Err(format!("flag provided but not defined: {arg}"));
    }

    if show_version {
        return Ok(CliArgs {
            show_version: true,
            host,
            port: 0,
        });
    }

    let listen_host = host.trim();
    let listen_host = if listen_host.is_empty() {
        "127.0.0.1"
    } else {
        listen_host
    };
    if !is_loopback_listen_host(listen_host) {
        return Err(format!(
            "refusing to listen on non-loopback host {listen_host:?}"
        ));
    }
    if !(0..=65535).contains(&port_val) {
        return Err(format!("invalid port {port_val}"));
    }

    Ok(CliArgs {
        show_version: false,
        host: listen_host.to_owned(),
        port: port_val as u16,
    })
}

fn format_bind_addr(host: &str, port: u16) -> String {
    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    if trimmed.contains(':') {
        format!("[{trimmed}]:{port}")
    } else {
        format!("{trimmed}:{port}")
    }
}

struct ChannelReader {
    rx: mpsc::Receiver<io::Result<Vec<u8>>>,
    buf: Vec<u8>,
    pos: usize,
}

impl ChannelReader {
    fn new(rx: mpsc::Receiver<io::Result<Vec<u8>>>) -> Self {
        Self {
            rx,
            buf: Vec::new(),
            pos: 0,
        }
    }
}

impl AsyncRead for ChannelReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.pos < self.buf.len() {
            let remaining = &self.buf[self.pos..];
            let to_copy = remaining.len().min(out.remaining());
            out.put_slice(&remaining[..to_copy]);
            self.pos += to_copy;
            if self.pos >= self.buf.len() {
                self.buf.clear();
                self.pos = 0;
            }
            return Poll::Ready(Ok(()));
        }

        match self.rx.poll_recv(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(None) => Poll::Ready(Ok(())),
            Poll::Ready(Some(Err(err))) => Poll::Ready(Err(err)),
            Poll::Ready(Some(Ok(chunk))) => {
                if chunk.is_empty() {
                    return Poll::Ready(Ok(()));
                }
                let to_copy = chunk.len().min(out.remaining());
                out.put_slice(&chunk[..to_copy]);
                if to_copy < chunk.len() {
                    self.buf = chunk;
                    self.pos = to_copy;
                }
                Poll::Ready(Ok(()))
            }
        }
    }
}

/// Reads stdin on a detached OS thread outside Tokio's blocking pool so an open stdin pipe
/// never prevents runtime shutdown on SIGTERM, SIGINT, or stdout write errors.
fn spawn_stdin_reader() -> io::Result<ChannelReader> {
    let (tx, rx) = mpsc::channel::<io::Result<Vec<u8>>>(16);
    std::thread::Builder::new()
        .name("bridge-stdin".to_owned())
        .spawn(move || {
            let mut stdin = io::stdin();
            let mut buf = [0u8; 8192];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.blocking_send(Ok(buf[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => {
                        let _ = tx.blocking_send(Err(err));
                        break;
                    }
                }
            }
        })?;
    Ok(ChannelReader::new(rx))
}

async fn run_async(cli: CliArgs) -> u8 {
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let writer_shutdown_tx = shutdown_tx.clone();
    let writer = Arc::new(ControlWriter::with_write_error_handler(
        io::stdout(),
        move |_| {
            let _ = writer_shutdown_tx.send(true);
        },
    ));
    let store = Arc::new(LeaseStore::new());
    let transports = Arc::new(TransportPool::new());

    let bind_addr = format_bind_addr(&cli.host, cli.port);
    let listener = match TcpListener::bind(&bind_addr).await {
        Ok(ln) => ln,
        Err(err) => {
            if is_addr_in_use(&err) || (cli.port != 0 && is_bind_permission_denied(&err)) {
                let _ = writer.send(&BridgeOutMessage::port_in_use(cli.port, err.to_string()));
                return 3;
            }
            let _ = writer.send(&BridgeOutMessage::error(format!(
                "listen {bind_addr}: {err}"
            )));
            return 1;
        }
    };

    let (actual_host, actual_port) = match listener.local_addr() {
        Ok(SocketAddr::V4(v4)) => (v4.ip().to_string(), v4.port()),
        Ok(SocketAddr::V6(v6)) => (v6.ip().to_string(), v6.port()),
        Err(_) => (cli.host.clone(), cli.port),
    };

    let server = Arc::new(
        BridgeServer::new(
            Arc::clone(&store),
            Arc::clone(&transports),
            Some(Arc::clone(&writer)),
        )
        .with_shutdown(shutdown_rx.clone()),
    );

    // Register OS signal handlers before emitting `ready` so a signal sent immediately after
    // startup is caught instead of racing with handler setup.
    #[cfg(unix)]
    let (mut sigterm, mut sigint) = {
        use tokio::signal::unix::{SignalKind, signal};
        (
            signal(SignalKind::terminate()).ok(),
            signal(SignalKind::interrupt()).ok(),
        )
    };
    #[cfg(windows)]
    let (mut ctrl_c_sig, mut ctrl_break_sig, mut ctrl_close_sig, mut ctrl_shutdown_sig) = {
        use tokio::signal::windows;
        (
            windows::ctrl_c().ok(),
            windows::ctrl_break().ok(),
            windows::ctrl_close().ok(),
            windows::ctrl_shutdown().ok(),
        )
    };

    {
        let tx = shutdown_tx.clone();
        let mut rx = shutdown_rx.clone();
        tokio::spawn(async move {
            if *rx.borrow_and_update() {
                return;
            }
            #[cfg(unix)]
            {
                tokio::select! {
                    _ = async {
                        if let Some(ref mut s) = sigint {
                            s.recv().await;
                        } else {
                            let _ = tokio::signal::ctrl_c().await;
                        }
                    } => { let _ = tx.send(true); }
                    _ = async {
                        if let Some(ref mut s) = sigterm {
                            s.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => { let _ = tx.send(true); }
                    _ = rx.changed() => {}
                }
            }
            #[cfg(windows)]
            {
                tokio::select! {
                    _ = async {
                        if let Some(ref mut s) = ctrl_c_sig {
                            s.recv().await;
                        } else {
                            let _ = tokio::signal::ctrl_c().await;
                        }
                    } => { let _ = tx.send(true); }
                    _ = async {
                        if let Some(ref mut s) = ctrl_break_sig {
                            s.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => { let _ = tx.send(true); }
                    _ = async {
                        if let Some(ref mut s) = ctrl_close_sig {
                            s.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => { let _ = tx.send(true); }
                    _ = async {
                        if let Some(ref mut s) = ctrl_shutdown_sig {
                            s.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => { let _ = tx.send(true); }
                    _ = rx.changed() => {}
                }
            }
            #[cfg(not(any(unix, windows)))]
            {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => { let _ = tx.send(true); }
                    _ = rx.changed() => {}
                }
            }
        });
    }

    if writer
        .send(&BridgeOutMessage::ready(
            actual_host,
            actual_port,
            BRIDGE_VERSION.to_owned(),
        ))
        .is_err()
    {
        let _ = shutdown_tx.send(true);
        drop(listener);
        return 0;
    }

    // Stdin JSONL control loop: EOF or `shutdown` command triggers graceful shutdown.
    match spawn_stdin_reader() {
        Ok(stdin_reader) => {
            let tx = shutdown_tx.clone();
            let rx = shutdown_rx.clone();
            let store_clone = Arc::clone(&store);
            let writer_clone = Arc::clone(&writer);
            tokio::spawn(async move {
                let stdin = BufReader::new(stdin_reader);
                let tx_cb = tx.clone();
                run_control_loop(stdin, store_clone, Some(writer_clone), rx, move || {
                    let _ = tx_cb.send(true);
                })
                .await;
                let _ = tx.send(true);
            });
        }
        Err(err) => {
            eprintln!("bridge: stdin reader error: {err}");
            let _ = shutdown_tx.send(true);
            drop(listener);
            return 1;
        }
    }

    let graceful = GracefulShutdown::new();
    let mut conn_tasks = JoinSet::new();
    let mut builder = AutoBuilder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(30));

    loop {
        if *shutdown_rx.borrow_and_update() {
            break;
        }
        while conn_tasks.try_join_next().is_some() {}
        let accept_res = tokio::select! {
            biased;
            res = shutdown_rx.changed() => {
                if res.is_err() || *shutdown_rx.borrow_and_update() {
                    break;
                }
                continue;
            }
            res = listener.accept() => res,
        };

        let (stream, _) = match accept_res {
            Ok(pair) => pair,
            Err(err) => {
                eprintln!("bridge: accept error: {err}");
                continue;
            }
        };

        let _ = stream.set_nodelay(true);
        let io = TokioIo::new(stream);
        let srv = Arc::clone(&server);
        let conn = builder.serve_connection(
            io,
            service_fn(move |req| {
                let srv = Arc::clone(&srv);
                async move { Ok::<_, Infallible>(srv.handle(req).await) }
            }),
        );
        let fut = graceful.watch(conn.into_owned());
        conn_tasks.spawn(async move {
            let _ = fut.await;
        });
    }

    drop(listener);
    let _ = tokio::time::timeout(Duration::from_secs(3), graceful.shutdown()).await;
    conn_tasks.abort_all();
    let _ = tokio::time::timeout(Duration::from_millis(250), async {
        while conn_tasks.join_next().await.is_some() {}
    })
    .await;
    0
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let cli = match parse_args(&args) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("bridge: {msg}");
            return ExitCode::from(2);
        }
    };
    if cli.show_version {
        println!("{BRIDGE_VERSION}");
        return ExitCode::SUCCESS;
    }

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("bridge: runtime error: {err}");
            return ExitCode::from(1);
        }
    };

    let code = rt.block_on(run_async(cli));
    rt.shutdown_timeout(Duration::from_millis(250));
    ExitCode::from(code)
}
