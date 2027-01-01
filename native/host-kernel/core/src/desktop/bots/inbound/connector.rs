//! Official and self-hosted `/v1/host` WebSocket connector for Bot webhooks.
//!
//! Mirrors `WebhookConnector` in `src/agent-host/bots/webhooks.ts` on a single
//! dedicated Tokio `current_thread` runtime with zero polling, race-proof
//! connection epochs, bounded async request/reply handling, and joined shutdown.
//!
//! Security invariants:
//! - Requires TLS except for explicitly configured self-hosted relays on a
//!   literal loopback IP. Official tokens never use this exception.
//! - Never follows HTTP redirects and never transmits credentials to redirected
//!   targets or untrusted schemes.
//! - Rejects unsupported TLS pins and explicit or active environment proxies
//!   synchronously before any network or runtime side effects (no downgrade).
//! - Bearer tokens are held in `SecretBytes`, scrubbed on drop, marked sensitive
//!   on HTTP headers, and omitted from all `Debug`, `Display`, error, and status
//!   outputs.

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::pin::Pin;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::Url;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep, timeout};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
};

use crate::desktop::account::vault::{SecretBytes, zero_string};

use super::InboundRequest;

pub const DEFAULT_PING_INTERVAL: Duration = Duration::from_secs(30);
pub const DEFAULT_INITIAL_BACKOFF: Duration = Duration::from_secs(2);
pub const DEFAULT_MAX_BACKOFF: Duration = Duration::from_secs(60);
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
pub const DEFAULT_WELCOME_TIMEOUT: Duration = Duration::from_secs(15);
pub const DEFAULT_SEND_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_HANDLER_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_MAX_IN_FLIGHT: usize = 32;
pub const MAX_PAYLOAD_BYTES: usize = 512 * 1024;

const MAX_URL_BYTES: usize = 2048;
const MAX_TOKEN_BYTES: usize = 8192;
const MAX_HOST_ID_BYTES: usize = 128;
const MAX_ENTRY_IDS: usize = 2000;
const MAX_REASON_CHARS: usize = 200;
const CLOSE_TIMEOUT: Duration = Duration::from_millis(250);
const PING_FRAME: &str = r#"{"type":"ping"}"#;

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;
type BoxAckFuture = Pin<Box<dyn Future<Output = String> + Send + 'static>>;
type CallHandler = Arc<dyn Fn(InboundRequest) -> BoxAckFuture + Send + Sync>;

/// Typed connector target inputs supplied by the broker/main layer.
///
/// Host ID generation, persistence, and account/profile resolution stay outside
/// this module. `Debug` redacts `token`, `tls_pin`, and `proxy`.
pub struct ConnectorTarget {
    pub url: String,
    pub token: SecretBytes,
    pub host_id: String,
    pub entry_ids: Vec<String>,
    pub tls_pin: Option<String>,
    pub proxy: Option<String>,
}

impl ConnectorTarget {
    pub fn new(
        url: impl Into<String>,
        token: SecretBytes,
        host_id: impl Into<String>,
        entry_ids: Vec<String>,
    ) -> Self {
        Self {
            url: url.into(),
            token,
            host_id: host_id.into(),
            entry_ids,
            tls_pin: None,
            proxy: None,
        }
    }

    pub fn with_tls_pin(mut self, pin: Option<String>) -> Self {
        self.tls_pin = pin;
        self
    }

    pub fn with_proxy(mut self, proxy: Option<String>) -> Self {
        self.proxy = proxy;
        self
    }
}

impl fmt::Debug for ConnectorTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let host_summary = Url::parse(&self.url)
            .ok()
            .and_then(|u| u.host_str().map(|h| format!("{}://{h}", u.scheme())))
            .unwrap_or_else(|| "[invalid]".into());
        f.debug_struct("ConnectorTarget")
            .field("endpoint", &host_summary)
            .field("host_id", &self.host_id)
            .field("entry_ids", &self.entry_ids.len())
            .field("token", &"[redacted]")
            .field(
                "has_tls_pin",
                &self.tls_pin.as_deref().is_some_and(|p| !p.is_empty()),
            )
            .field(
                "has_proxy",
                &self.proxy.as_deref().is_some_and(|p| !p.is_empty()),
            )
            .finish()
    }
}

/// Runtime timeouts, backoff bounds, and concurrency limits for `WebhookConnector`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectorConfig {
    pub ping_interval: Duration,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
    pub handshake_timeout: Duration,
    pub welcome_timeout: Duration,
    pub send_timeout: Duration,
    pub handler_timeout: Duration,
    pub idle_timeout: Option<Duration>,
    pub max_in_flight: usize,
    pub check_env_proxy: bool,
    pub(super) allow_insecure_loopback: bool,
}

impl Default for ConnectorConfig {
    fn default() -> Self {
        Self {
            ping_interval: DEFAULT_PING_INTERVAL,
            initial_backoff: DEFAULT_INITIAL_BACKOFF,
            max_backoff: DEFAULT_MAX_BACKOFF,
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            welcome_timeout: DEFAULT_WELCOME_TIMEOUT,
            send_timeout: DEFAULT_SEND_TIMEOUT,
            handler_timeout: DEFAULT_HANDLER_TIMEOUT,
            idle_timeout: None,
            max_in_flight: DEFAULT_MAX_IN_FLIGHT,
            check_env_proxy: true,
            allow_insecure_loopback: false,
        }
    }
}

impl ConnectorConfig {
    #[cfg(test)]
    pub fn allow_insecure_loopback_for_tests(mut self) -> Self {
        self.allow_insecure_loopback = true;
        self
    }

    fn validate(&self) -> Result<(), ConnectorError> {
        let non_zero = |d: Duration| !d.is_zero();
        if !non_zero(self.ping_interval)
            || !non_zero(self.initial_backoff)
            || !non_zero(self.max_backoff)
            || self.max_backoff < self.initial_backoff
            || !non_zero(self.handshake_timeout)
            || !non_zero(self.welcome_timeout)
            || !non_zero(self.send_timeout)
            || !non_zero(self.handler_timeout)
            || self.idle_timeout.is_some_and(|d| d.is_zero())
            || self.max_in_flight == 0
        {
            return Err(ConnectorError::InvalidConfig);
        }
        Ok(())
    }
}

/// Secret-free error codes returned by validation or recorded in status snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectorError {
    InvalidConfig,
    InvalidUrl,
    UnsupportedScheme,
    UnsupportedTlsPin,
    UnsupportedProxy,
    InvalidToken,
    InvalidHostId,
    InvalidEntryId,
    RuntimeUnavailable,
    ChannelClosed,
    HandshakeTimeout,
    WelcomeTimeout,
    SendTimeout,
    IdleTimeout,
    RedirectRejected(u16),
    HttpStatus(u16),
    Transport,
    Closed,
    Shutdown,
}

impl fmt::Display for ConnectorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig => f.write_str("invalid connector configuration"),
            Self::InvalidUrl => f.write_str("invalid connector url"),
            Self::UnsupportedScheme => f.write_str("connector requires wss or https"),
            Self::UnsupportedTlsPin => f.write_str("invalid relay TLS pin"),
            Self::UnsupportedProxy => f.write_str("proxy configuration is not supported"),
            Self::InvalidToken => f.write_str("invalid connector bearer token"),
            Self::InvalidHostId => f.write_str("invalid connector host id"),
            Self::InvalidEntryId => f.write_str("invalid webhook entry id"),
            Self::RuntimeUnavailable => f.write_str("connector runtime unavailable"),
            Self::ChannelClosed => f.write_str("connector command channel closed"),
            Self::HandshakeTimeout => f.write_str("connector handshake timed out"),
            Self::WelcomeTimeout => f.write_str("connector welcome timed out"),
            Self::SendTimeout => f.write_str("connector frame write timed out"),
            Self::IdleTimeout => f.write_str("connector idle timeout"),
            Self::RedirectRejected(code) => write!(f, "connector rejected redirect ({code})"),
            Self::HttpStatus(code) => write!(f, "connector handshake rejected ({code})"),
            Self::Transport => f.write_str("connector transport error"),
            Self::Closed => f.write_str("connector socket closed"),
            Self::Shutdown => f.write_str("connector shut down"),
        }
    }
}

impl std::error::Error for ConnectorError {}

/// Coarse connection lifecycle state exposed to the broker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectorState {
    Idle,
    Connecting,
    Connected,
    Welcomed,
    Backoff,
    Stopped,
}

/// Secret-free operational status snapshot of `WebhookConnector`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectorSnapshot {
    pub state: ConnectorState,
    pub epoch: u64,
    pub connect_attempts: u64,
    pub welcomes: u64,
    pub registered_count: usize,
    pub taken_count: usize,
    pub in_flight: usize,
    pub overloaded_count: u64,
    pub timed_out_count: u64,
    pub last_error: Option<ConnectorError>,
}

impl Default for ConnectorSnapshot {
    fn default() -> Self {
        Self {
            state: ConnectorState::Idle,
            epoch: 0,
            connect_attempts: 0,
            welcomes: 0,
            registered_count: 0,
            taken_count: 0,
            in_flight: 0,
            overloaded_count: 0,
            timed_out_count: 0,
            last_error: None,
        }
    }
}

/// Validates a `ConnectorTarget` against `ConnectorConfig` and current proxy
/// environment variables without performing any network or runtime side effects.
pub fn validate_target(
    target: &ConnectorTarget,
    config: &ConnectorConfig,
) -> Result<String, ConnectorError> {
    config.validate()?;
    validate_target_parts(target, config, |k| std::env::var(k).ok()).map(|v| v.ws_url)
}

/// Encodes the connector `webhooks` registration frame matching `webhooksFrame`
/// in `src/agent-host/bots/webhooks.ts`.
pub fn webhooks_frame(entry_ids: &[String]) -> String {
    json!({
        "type": "webhooks",
        "entryIds": entry_ids,
    })
    .to_string()
}

struct ValidatedTarget {
    ws_url: String,
    tls_pin: Option<String>,
    tls: Option<Arc<rustls::ClientConfig>>,
    token: SecretBytes,
    host_id: String,
    entry_ids: Vec<String>,
}

impl ValidatedTarget {
    fn same_endpoint(&self, other: &Self) -> bool {
        self.ws_url == other.ws_url
            && self.tls_pin == other.tls_pin
            && self.host_id == other.host_id
            && bool::from(self.token.as_bytes().ct_eq(other.token.as_bytes()))
    }
}

enum Command {
    Sync(Option<ValidatedTarget>),
    UpdateEntries(Vec<String>),
    Refresh,
}

/// Cancellable handle to the single-runtime official `/v1/host` webhook connector.
///
/// Dropping the handle cancels active I/O and in-flight handler tasks and joins
/// the dedicated runtime thread.
pub struct WebhookConnector {
    config: ConnectorConfig,
    cmd_tx: mpsc::UnboundedSender<Command>,
    shutdown_tx: watch::Sender<bool>,
    status_rx: watch::Receiver<ConnectorSnapshot>,
    worker: Option<JoinHandle<()>>,
}

impl fmt::Debug for WebhookConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookConnector")
            .field("snapshot", &self.snapshot())
            .finish()
    }
}

impl WebhookConnector {
    /// Starts the dedicated single-thread I/O runtime in an idle state.
    pub fn start<F, Fut>(config: ConnectorConfig, on_call: F) -> Result<Self, ConnectorError>
    where
        F: Fn(InboundRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = String> + Send + 'static,
    {
        config.validate()?;
        Self::spawn_runtime(config, None, on_call)
    }

    /// Validates `target` before spawning the runtime thread or touching the network.
    pub fn start_with_target<F, Fut>(
        config: ConnectorConfig,
        target: ConnectorTarget,
        on_call: F,
    ) -> Result<Self, ConnectorError>
    where
        F: Fn(InboundRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = String> + Send + 'static,
    {
        config.validate()?;
        let validated = validate_target_into(target, &config, |k| std::env::var(k).ok())?;
        Self::spawn_runtime(config, Some(validated), on_call)
    }

    fn spawn_runtime<F, Fut>(
        config: ConnectorConfig,
        initial: Option<ValidatedTarget>,
        on_call: F,
    ) -> Result<Self, ConnectorError>
    where
        F: Fn(InboundRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = String> + Send + 'static,
    {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .map_err(|_| ConnectorError::RuntimeUnavailable)?;

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (status_tx, status_rx) = watch::channel(ConnectorSnapshot::default());
        let handler: CallHandler = Arc::new(move |req| Box::pin(on_call(req)));
        let worker_cfg = config.clone();

        let worker = thread::Builder::new()
            .name("bots-webhook-connector".into())
            .spawn(move || {
                runtime.block_on(run_connector_loop(
                    worker_cfg,
                    initial,
                    cmd_rx,
                    shutdown_rx,
                    status_tx,
                    handler,
                ));
            })
            .map_err(|_| ConnectorError::RuntimeUnavailable)?;

        Ok(Self {
            config,
            cmd_tx,
            shutdown_tx,
            status_rx,
            worker: Some(worker),
        })
    }

    /// Validates `target` synchronously before sending it to the I/O runtime.
    ///
    /// Passing `None` disconnects cleanly without unregistering (sign-out / route
    /// cleared). Passing `Some` with empty `entry_ids` unregisters if welcomed on
    /// the same endpoint and then closes cleanly.
    pub fn sync(&self, target: Option<ConnectorTarget>) -> Result<(), ConnectorError> {
        let validated = match target {
            Some(t) => Some(validate_target_into(t, &self.config, |k| {
                std::env::var(k).ok()
            })?),
            None => None,
        };
        self.cmd_tx
            .send(Command::Sync(validated))
            .map_err(|_| ConnectorError::ChannelClosed)
    }

    /// Clears the active route, disconnecting cleanly without sending `webhooks: []`.
    pub fn clear(&self) -> Result<(), ConnectorError> {
        self.sync(None)
    }

    /// Replaces the registered webhook entry IDs on the active target without
    /// re-supplying credentials. Rejects malformed IDs before sending.
    pub fn update_entries(&self, entry_ids: Vec<String>) -> Result<(), ConnectorError> {
        let validated = validate_entry_ids(&entry_ids)?;
        self.cmd_tx
            .send(Command::UpdateEntries(validated))
            .map_err(|_| ConnectorError::ChannelClosed)
    }

    /// Requests an immediate reconnect (cancelling backoff) or registration refresh.
    pub fn refresh(&self) -> Result<(), ConnectorError> {
        self.cmd_tx
            .send(Command::Refresh)
            .map_err(|_| ConnectorError::ChannelClosed)
    }

    /// Returns the latest secret-free status snapshot.
    pub fn snapshot(&self) -> ConnectorSnapshot {
        self.status_rx.borrow().clone()
    }

    /// Returns a watch receiver for observing state transitions without polling.
    pub fn status_watch(&self) -> watch::Receiver<ConnectorSnapshot> {
        self.status_rx.clone()
    }

    /// Returns whether the connector is connecting, connected, welcomed, or
    /// scheduled for backoff reconnect.
    pub fn has_active_connection(&self) -> bool {
        matches!(
            self.status_rx.borrow().state,
            ConnectorState::Connecting
                | ConnectorState::Connected
                | ConnectorState::Welcomed
                | ConnectorState::Backoff
        )
    }

    /// Cancels active I/O and in-flight handler tasks and joins the runtime thread.
    pub fn stop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }

    /// Consumes the handle, cancels active work, and joins the runtime thread.
    pub fn shutdown(mut self) {
        self.stop();
    }
}

impl Drop for WebhookConnector {
    fn drop(&mut self) {
        self.stop();
    }
}

struct AckMessage {
    epoch: u64,
    frame: String,
    timed_out: bool,
}

struct LoopState {
    config: ConnectorConfig,
    target: Option<ValidatedTarget>,
    conn_epoch: u64,
    backoff: Duration,
    snapshot: ConnectorSnapshot,
    status_tx: watch::Sender<ConnectorSnapshot>,
    handler: CallHandler,
    in_flight_sem: Arc<Semaphore>,
    ack_tx: mpsc::Sender<AckMessage>,
    ack_rx: mpsc::Receiver<AckMessage>,
    tasks: JoinSet<()>,
}

impl LoopState {
    fn publish(&self) {
        let _ = self.status_tx.send(self.snapshot.clone());
    }

    fn set_state(&mut self, state: ConnectorState) {
        self.snapshot.state = state;
        self.publish();
    }

    fn sync_in_flight_metric(&mut self) {
        let used = self
            .config
            .max_in_flight
            .saturating_sub(self.in_flight_sem.available_permits());
        if self.snapshot.in_flight != used {
            self.snapshot.in_flight = used;
            self.publish();
        }
    }

    fn bump_epoch(&mut self) {
        self.conn_epoch = self.conn_epoch.wrapping_add(1).max(1);
        self.snapshot.epoch = self.conn_epoch;
        while self.ack_rx.try_recv().is_ok() {}
    }

    fn has_runnable_target(&self) -> bool {
        self.target
            .as_ref()
            .is_some_and(|t| !t.entry_ids.is_empty())
    }

    fn next_backoff_delay(&mut self) -> Duration {
        let delay = self.backoff;
        let doubled = self.backoff.saturating_mul(2);
        self.backoff = if doubled > self.config.max_backoff {
            self.config.max_backoff
        } else {
            doubled
        };
        delay
    }

    fn reset_backoff(&mut self) {
        self.backoff = self.config.initial_backoff;
    }

    fn apply_idle_or_backoff_command(&mut self, cmd: Command) -> bool {
        match cmd {
            Command::Sync(None) => {
                self.bump_epoch();
                self.target = None;
                self.reset_backoff();
                self.snapshot.registered_count = 0;
                self.snapshot.taken_count = 0;
                self.set_state(ConnectorState::Idle);
                false
            }
            Command::Sync(Some(new_target)) => {
                let changed = self
                    .target
                    .as_ref()
                    .is_none_or(|cur| !cur.same_endpoint(&new_target));
                let was_empty = !self.has_runnable_target();
                if changed {
                    self.bump_epoch();
                    self.reset_backoff();
                }
                let now_runnable = !new_target.entry_ids.is_empty();
                self.target = Some(new_target);
                if !now_runnable {
                    self.bump_epoch();
                    self.reset_backoff();
                    self.snapshot.registered_count = 0;
                    self.snapshot.taken_count = 0;
                    self.set_state(ConnectorState::Idle);
                    false
                } else {
                    changed || was_empty
                }
            }
            Command::UpdateEntries(ids) => {
                let was_empty = !self.has_runnable_target();
                if let Some(target) = self.target.as_mut() {
                    target.entry_ids = ids;
                }
                if !self.has_runnable_target() {
                    self.bump_epoch();
                    self.reset_backoff();
                    self.snapshot.registered_count = 0;
                    self.snapshot.taken_count = 0;
                    self.set_state(ConnectorState::Idle);
                    false
                } else {
                    was_empty
                }
            }
            Command::Refresh => {
                if self.has_runnable_target() {
                    self.reset_backoff();
                    true
                } else {
                    false
                }
            }
        }
    }

    async fn abort_all_tasks(&mut self) {
        self.tasks.abort_all();
        while self.tasks.join_next().await.is_some() {}
        self.sync_in_flight_metric();
    }
}

async fn run_connector_loop(
    config: ConnectorConfig,
    initial: Option<ValidatedTarget>,
    mut cmd_rx: mpsc::UnboundedReceiver<Command>,
    mut shutdown_rx: watch::Receiver<bool>,
    status_tx: watch::Sender<ConnectorSnapshot>,
    handler: CallHandler,
) {
    let ack_cap = config.max_in_flight.saturating_mul(2).max(16);
    let (ack_tx, ack_rx) = mpsc::channel(ack_cap);
    let initial_backoff = config.initial_backoff;
    let max_in_flight = config.max_in_flight;

    let mut state = LoopState {
        config,
        target: initial,
        conn_epoch: 0,
        backoff: initial_backoff,
        snapshot: ConnectorSnapshot::default(),
        status_tx,
        handler,
        in_flight_sem: Arc::new(Semaphore::new(max_in_flight)),
        ack_tx,
        ack_rx,
        tasks: JoinSet::new(),
    };
    state.publish();

    let mut wait_backoff = false;

    'outer: loop {
        if *shutdown_rx.borrow_and_update() {
            break 'outer;
        }

        // Phase 1: Dormant idle when no target or empty entry_ids.
        if !state.has_runnable_target() {
            wait_backoff = false;
            state.set_state(ConnectorState::Idle);
            loop {
                tokio::select! {
                    biased;
                    _ = wait_shutdown(&mut shutdown_rx) => break 'outer,
                    Some(_) = state.tasks.join_next(), if !state.tasks.is_empty() => {
                        state.sync_in_flight_metric();
                    }
                    maybe_cmd = cmd_rx.recv() => {
                        let Some(cmd) = maybe_cmd else { break 'outer; };
                        state.apply_idle_or_backoff_command(cmd);
                        if state.has_runnable_target() {
                            break;
                        }
                    }
                }
            }
            continue 'outer;
        }

        // Phase 2: Exponential backoff before reconnecting.
        if wait_backoff {
            wait_backoff = false;
            let delay = state.next_backoff_delay();
            state.set_state(ConnectorState::Backoff);
            let timer = sleep(delay);
            tokio::pin!(timer);
            loop {
                tokio::select! {
                    biased;
                    _ = wait_shutdown(&mut shutdown_rx) => break 'outer,
                    Some(_) = state.tasks.join_next(), if !state.tasks.is_empty() => {
                        state.sync_in_flight_metric();
                    }
                    maybe_cmd = cmd_rx.recv() => {
                        let Some(cmd) = maybe_cmd else { break 'outer; };
                        let wake_now = state.apply_idle_or_backoff_command(cmd);
                        if !state.has_runnable_target() {
                            continue 'outer;
                        }
                        if wake_now {
                            break;
                        }
                    }
                    _ = &mut timer => break,
                }
            }
        }

        // Phase 3: Handshake / connect with bounded timeout and immediate cancellation.
        state.bump_epoch();
        state.snapshot.connect_attempts = state.snapshot.connect_attempts.saturating_add(1);
        state.set_state(ConnectorState::Connecting);

        let connect_req = match state.target.as_ref().map(build_client_request) {
            Some(Ok(req)) => req,
            Some(Err(err)) => {
                state.snapshot.last_error = Some(err);
                state.publish();
                wait_backoff = true;
                continue 'outer;
            }
            None => continue 'outer,
        };

        let ws_cfg = WebSocketConfig::default()
            .max_message_size(Some(MAX_PAYLOAD_BYTES))
            .max_frame_size(Some(MAX_PAYLOAD_BYTES));
        let tls = state
            .target
            .as_ref()
            .and_then(|t| t.tls.clone())
            .map(Connector::Rustls);
        let connect_fut = connect_async_tls_with_config(connect_req, Some(ws_cfg), true, tls);
        tokio::pin!(connect_fut);
        let handshake_timer = sleep(state.config.handshake_timeout);
        tokio::pin!(handshake_timer);

        let ws_stream = loop {
            tokio::select! {
                biased;
                _ = wait_shutdown(&mut shutdown_rx) => break 'outer,
                Some(_) = state.tasks.join_next(), if !state.tasks.is_empty() => {
                    state.sync_in_flight_metric();
                }
                maybe_cmd = cmd_rx.recv() => {
                    let Some(cmd) = maybe_cmd else { break 'outer; };
                    match cmd {
                        Command::Sync(None) => {
                            state.apply_idle_or_backoff_command(Command::Sync(None));
                            continue 'outer;
                        }
                        Command::Sync(Some(new_target)) => {
                            let same = state
                                .target
                                .as_ref()
                                .is_some_and(|cur| cur.same_endpoint(&new_target));
                            if new_target.entry_ids.is_empty() {
                                state.apply_idle_or_backoff_command(Command::Sync(Some(new_target)));
                                continue 'outer;
                            }
                            state.target = Some(new_target);
                            if !same {
                                state.reset_backoff();
                                continue 'outer;
                            }
                        }
                        Command::UpdateEntries(ids) => {
                            if let Some(target) = state.target.as_mut() {
                                target.entry_ids = ids;
                            }
                            if !state.has_runnable_target() {
                                state.bump_epoch();
                                state.reset_backoff();
                                state.set_state(ConnectorState::Idle);
                                continue 'outer;
                            }
                        }
                        Command::Refresh => {}
                    }
                }
                _ = &mut handshake_timer => {
                    state.snapshot.last_error = Some(ConnectorError::HandshakeTimeout);
                    state.publish();
                    wait_backoff = true;
                    continue 'outer;
                }
                res = &mut connect_fut => match res {
                    Ok((stream, _resp)) => break stream,
                    Err(err) => {
                        state.snapshot.last_error = Some(classify_ws_error(&err));
                        state.publish();
                        wait_backoff = true;
                        continue 'outer;
                    }
                }
            }
        };

        // Phase 4: Connected session loop.
        match run_connected_session(&mut state, ws_stream, &mut cmd_rx, &mut shutdown_rx).await {
            SessionExit::Shutdown => break 'outer,
            SessionExit::ReconnectNow => {
                wait_backoff = false;
            }
            SessionExit::Backoff => {
                wait_backoff = true;
            }
            SessionExit::Idle => {
                wait_backoff = false;
            }
        }
    }

    state.bump_epoch();
    state.abort_all_tasks().await;
    state.snapshot.registered_count = 0;
    state.snapshot.taken_count = 0;
    state.set_state(ConnectorState::Stopped);
}

enum SessionExit {
    Shutdown,
    ReconnectNow,
    Backoff,
    Idle,
}

async fn run_connected_session(
    state: &mut LoopState,
    mut ws: WsStream,
    cmd_rx: &mut mpsc::UnboundedReceiver<Command>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> SessionExit {
    state.set_state(ConnectorState::Connected);
    let session_epoch = state.conn_epoch;
    let mut welcomed = false;
    let mut last_sent_entries: Option<Vec<String>> = None;

    let welcome_timer = sleep(state.config.welcome_timeout);
    tokio::pin!(welcome_timer);

    let mut ping_ticker = interval_at(
        Instant::now() + state.config.ping_interval,
        state.config.ping_interval,
    );
    ping_ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

    let idle_duration = state.config.idle_timeout;
    let idle_timer = sleep(idle_duration.unwrap_or(Duration::from_secs(3600)));
    tokio::pin!(idle_timer);

    loop {
        tokio::select! {
            biased;
            _ = wait_shutdown(shutdown_rx) => {
                close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                return SessionExit::Shutdown;
            }
            Some(_) = state.tasks.join_next(), if !state.tasks.is_empty() => {
                state.sync_in_flight_metric();
            }
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                    return SessionExit::Shutdown;
                };
                match cmd {
                    Command::Sync(None) => {
                        // Sign-out / route cleared: close without sending webhooks: [].
                        state.bump_epoch();
                        state.target = None;
                        state.reset_backoff();
                        state.snapshot.registered_count = 0;
                        state.snapshot.taken_count = 0;
                        close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                        return SessionExit::Idle;
                    }
                    Command::Sync(Some(new_target)) => {
                        let same = state
                            .target
                            .as_ref()
                            .is_some_and(|cur| cur.same_endpoint(&new_target));
                        if !same {
                            state.bump_epoch();
                            state.reset_backoff();
                            state.snapshot.registered_count = 0;
                            state.snapshot.taken_count = 0;
                            let runnable = !new_target.entry_ids.is_empty();
                            state.target = Some(new_target);
                            close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                            return if runnable {
                                SessionExit::ReconnectNow
                            } else {
                                SessionExit::Idle
                            };
                        }
                        if new_target.entry_ids.is_empty() {
                            if welcomed
                                && last_sent_entries
                                    .as_ref()
                                    .is_some_and(|sent| !sent.is_empty())
                            {
                                let _ = send_bounded(
                                    &mut ws,
                                    Message::text(webhooks_frame(&[])),
                                    state.config.send_timeout,
                                    shutdown_rx,
                                )
                                .await;
                            }
                            state.bump_epoch();
                            state.reset_backoff();
                            state.snapshot.registered_count = 0;
                            state.snapshot.taken_count = 0;
                            state.target = Some(new_target);
                            close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                            return SessionExit::Idle;
                        }
                        let new_ids = new_target.entry_ids.clone();
                        state.target = Some(new_target);
                        if welcomed && last_sent_entries.as_deref() != Some(new_ids.as_slice()) {
                            let frame = webhooks_frame(&new_ids);
                            if let Err(err) = send_bounded(
                                &mut ws,
                                Message::text(frame),
                                state.config.send_timeout,
                                shutdown_rx,
                            )
                            .await
                            {
                                if err == ConnectorError::Shutdown {
                                    close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                                    return SessionExit::Shutdown;
                                }
                                state.snapshot.last_error = Some(err);
                                state.publish();
                                close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                                return SessionExit::Backoff;
                            }
                            last_sent_entries = Some(new_ids);
                        }
                    }
                    Command::UpdateEntries(ids) => {
                        let Some(target) = state.target.as_mut() else {
                            continue;
                        };
                        if ids.is_empty() {
                            if welcomed
                                && last_sent_entries
                                    .as_ref()
                                    .is_some_and(|sent| !sent.is_empty())
                            {
                                let _ = send_bounded(
                                    &mut ws,
                                    Message::text(webhooks_frame(&[])),
                                    state.config.send_timeout,
                                    shutdown_rx,
                                )
                                .await;
                            }
                            target.entry_ids = ids;
                            state.bump_epoch();
                            state.reset_backoff();
                            state.snapshot.registered_count = 0;
                            state.snapshot.taken_count = 0;
                            close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                            return SessionExit::Idle;
                        }
                        target.entry_ids = ids.clone();
                        if welcomed && last_sent_entries.as_deref() != Some(ids.as_slice()) {
                            let frame = webhooks_frame(&ids);
                            if let Err(err) = send_bounded(
                                &mut ws,
                                Message::text(frame),
                                state.config.send_timeout,
                                shutdown_rx,
                            )
                            .await
                            {
                                if err == ConnectorError::Shutdown {
                                    close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                                    return SessionExit::Shutdown;
                                }
                                state.snapshot.last_error = Some(err);
                                state.publish();
                                close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                                return SessionExit::Backoff;
                            }
                            last_sent_entries = Some(ids);
                        }
                    }
                    Command::Refresh => {
                        if welcomed
                            && let Some(target) = state.target.as_ref()
                            && !target.entry_ids.is_empty()
                        {
                            let frame = webhooks_frame(&target.entry_ids);
                            if let Err(err) = send_bounded(
                                &mut ws,
                                Message::text(frame),
                                state.config.send_timeout,
                                shutdown_rx,
                            )
                            .await
                            {
                                if err == ConnectorError::Shutdown {
                                    close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                                    return SessionExit::Shutdown;
                                }
                                state.snapshot.last_error = Some(err);
                                state.publish();
                                close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                                return SessionExit::Backoff;
                            }
                            last_sent_entries = Some(target.entry_ids.clone());
                        }
                    }
                }
            }
            Some(ack) = state.ack_rx.recv() => {
                state.sync_in_flight_metric();
                if ack.timed_out {
                    state.snapshot.timed_out_count =
                        state.snapshot.timed_out_count.saturating_add(1);
                    state.publish();
                }
                // Drop any ack produced by an older connection epoch.
                if ack.epoch != session_epoch || ack.frame.is_empty() {
                    continue;
                }
                if ack.frame.len() > MAX_PAYLOAD_BYTES {
                    continue;
                }
                if let Err(err) = send_bounded(
                    &mut ws,
                    Message::text(ack.frame),
                    state.config.send_timeout,
                    shutdown_rx,
                )
                .await
                {
                    if err == ConnectorError::Shutdown {
                        close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                        return SessionExit::Shutdown;
                    }
                    state.snapshot.last_error = Some(err);
                    state.publish();
                    close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                    return SessionExit::Backoff;
                }
            }
            _ = &mut welcome_timer, if !welcomed => {
                state.bump_epoch();
                state.snapshot.last_error = Some(ConnectorError::WelcomeTimeout);
                state.publish();
                close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                return SessionExit::Backoff;
            }
            _ = ping_ticker.tick(), if welcomed => {
                if let Err(err) = send_bounded(
                    &mut ws,
                    Message::text(PING_FRAME),
                    state.config.send_timeout,
                    shutdown_rx,
                )
                .await
                {
                    if err == ConnectorError::Shutdown {
                        close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                        return SessionExit::Shutdown;
                    }
                    state.snapshot.last_error = Some(err);
                    state.publish();
                    close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                    return SessionExit::Backoff;
                }
            }
            _ = &mut idle_timer, if welcomed && idle_duration.is_some() => {
                state.bump_epoch();
                state.snapshot.last_error = Some(ConnectorError::IdleTimeout);
                state.publish();
                close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                return SessionExit::Backoff;
            }
            maybe_msg = ws.next() => {
                match maybe_msg {
                    Some(Ok(Message::Text(text))) => {
                        if let Some(d) = idle_duration {
                            idle_timer.as_mut().reset(Instant::now() + d);
                        }
                        match InboundRequest::parse_connector_frame(text.as_str()) {
                            Ok(Some(req)) => {
                                if !welcomed {
                                    continue;
                                }
                                if let Some(immediate_ack) =
                                    dispatch_webhook_delivery(state, session_epoch, req)
                                    && let Err(err) = send_bounded(
                                        &mut ws,
                                        Message::text(immediate_ack),
                                        state.config.send_timeout,
                                        shutdown_rx,
                                    )
                                    .await
                                {
                                    if err == ConnectorError::Shutdown {
                                        close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                                        return SessionExit::Shutdown;
                                    }
                                    state.snapshot.last_error = Some(err);
                                    state.publish();
                                    close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                                    return SessionExit::Backoff;
                                }
                            }
                            Ok(None) => {
                                match parse_control_frame(text.as_str()) {
                                    Some(ControlFrame::Welcome) if !welcomed => {
                                        welcomed = true;
                                        state.reset_backoff();
                                        state.snapshot.welcomes =
                                            state.snapshot.welcomes.saturating_add(1);
                                        state.snapshot.last_error = None;
                                        state.set_state(ConnectorState::Welcomed);
                                        ping_ticker = interval_at(
                                            Instant::now() + state.config.ping_interval,
                                            state.config.ping_interval,
                                        );
                                        ping_ticker
                                            .set_missed_tick_behavior(MissedTickBehavior::Delay);
                                        if let Some(d) = idle_duration {
                                            idle_timer.as_mut().reset(Instant::now() + d);
                                        }
                                        let Some(target) = state.target.as_ref() else {
                                            close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                                            return SessionExit::Idle;
                                        };
                                        let hello = hello_frame(&target.host_id);
                                        let reg = webhooks_frame(&target.entry_ids);
                                        let sent_ids = target.entry_ids.clone();
                                        if let Err(err) = send_bounded(
                                            &mut ws,
                                            Message::text(hello),
                                            state.config.send_timeout,
                                            shutdown_rx,
                                        )
                                        .await
                                        {
                                            if err == ConnectorError::Shutdown {
                                                close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                                                return SessionExit::Shutdown;
                                            }
                                            state.snapshot.last_error = Some(err);
                                            state.publish();
                                            close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                                            return SessionExit::Backoff;
                                        }
                                        if let Err(err) = send_bounded(
                                            &mut ws,
                                            Message::text(reg),
                                            state.config.send_timeout,
                                            shutdown_rx,
                                        )
                                        .await
                                        {
                                            if err == ConnectorError::Shutdown {
                                                close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                                                return SessionExit::Shutdown;
                                            }
                                            state.snapshot.last_error = Some(err);
                                            state.publish();
                                            close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                                            return SessionExit::Backoff;
                                        }
                                        last_sent_entries = Some(sent_ids);
                                    }
                                    Some(ControlFrame::WebhooksResult { registered, taken }) => {
                                        state.snapshot.registered_count = registered;
                                        state.snapshot.taken_count = taken;
                                        state.publish();
                                    }
                                    _ => {}
                                }
                            }
                            Err(_) => {}
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if let Some(d) = idle_duration {
                            idle_timer.as_mut().reset(Instant::now() + d);
                        }
                        if let Err(err) = send_bounded(
                            &mut ws,
                            Message::Pong(payload),
                            state.config.send_timeout,
                            shutdown_rx,
                        )
                        .await
                        {
                            if err == ConnectorError::Shutdown {
                                close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                                return SessionExit::Shutdown;
                            }
                            state.snapshot.last_error = Some(err);
                            state.publish();
                            close_quietly(&mut ws, CLOSE_TIMEOUT).await;
                            return SessionExit::Backoff;
                        }
                    }
                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Binary(_))) => {
                        if let Some(d) = idle_duration {
                            idle_timer.as_mut().reset(Instant::now() + d);
                        }
                    }
                    Some(Ok(Message::Frame(_))) => {}
                    Some(Ok(Message::Close(_))) | None => {
                        state.bump_epoch();
                        state.snapshot.last_error = Some(ConnectorError::Closed);
                        state.publish();
                        return SessionExit::Backoff;
                    }
                    Some(Err(err)) => {
                        state.bump_epoch();
                        state.snapshot.last_error = Some(classify_ws_error(&err));
                        state.publish();
                        return SessionExit::Backoff;
                    }
                }
            }
        }
    }
}

/// Dispatches an admitted wire delivery to the caller callback with bounded
/// concurrency and timeout. Returns an immediate `rate_limited` ack when at
/// capacity without blocking the I/O loop.
fn dispatch_webhook_delivery(
    state: &mut LoopState,
    session_epoch: u64,
    req: InboundRequest,
) -> Option<String> {
    let delivery_id = req.delivery_id().to_owned();
    let Ok(permit) = state.in_flight_sem.clone().try_acquire_owned() else {
        state.snapshot.overloaded_count = state.snapshot.overloaded_count.saturating_add(1);
        state.publish();
        return Some(format_ack_frame(&delivery_id, "rate_limited", ""));
    };
    state.sync_in_flight_metric();

    let handler = state.handler.clone();
    let ack_tx = state.ack_tx.clone();
    let handler_timeout = state.config.handler_timeout;

    state.tasks.spawn(async move {
        let (frame, timed_out) = match timeout(handler_timeout, (handler)(req)).await {
            Ok(raw_ack) => (raw_ack, false),
            Err(_) => (
                format_ack_frame(&delivery_id, "rejected", "Webhook handler timed out."),
                true,
            ),
        };
        drop(permit);
        if timed_out || !frame.is_empty() {
            let _ = ack_tx
                .send(AckMessage {
                    epoch: session_epoch,
                    frame,
                    timed_out,
                })
                .await;
        }
    });
    None
}

enum ControlFrame {
    Welcome,
    WebhooksResult { registered: usize, taken: usize },
}

fn parse_control_frame(text: &str) -> Option<ControlFrame> {
    let v: Value = serde_json::from_str(text).ok()?;
    match v.get("type")?.as_str()? {
        "welcome" => Some(ControlFrame::Welcome),
        "webhooks_result" => {
            let entry_ids = v.get("entryIds")?.as_array()?;
            let taken = v.get("taken")?.as_array()?;
            let registered = entry_ids
                .iter()
                .filter_map(Value::as_str)
                .filter(|id| is_valid_entry_id(id))
                .count();
            let taken_count = taken
                .iter()
                .filter_map(Value::as_str)
                .filter(|id| is_valid_entry_id(id))
                .count();
            Some(ControlFrame::WebhooksResult {
                registered,
                taken: taken_count,
            })
        }
        _ => None,
    }
}

fn hello_frame(host_id: &str) -> String {
    json!({
        "type": "hello",
        "hostId": host_id,
        "bots": [],
    })
    .to_string()
}

fn format_ack_frame(delivery_id: &str, status: &str, reason: &str) -> String {
    let normalized = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    let clipped: String = normalized.chars().take(MAX_REASON_CHARS).collect();
    if clipped.is_empty() {
        json!({
            "type": "webhook_ack",
            "deliveryId": delivery_id,
            "status": status,
        })
        .to_string()
    } else {
        json!({
            "type": "webhook_ack",
            "deliveryId": delivery_id,
            "status": status,
            "reason": clipped,
        })
        .to_string()
    }
}

fn build_client_request(
    target: &ValidatedTarget,
) -> Result<tokio_tungstenite::tungstenite::handshake::client::Request, ConnectorError> {
    let mut req = target
        .ws_url
        .as_str()
        .into_client_request()
        .map_err(|_| ConnectorError::InvalidUrl)?;
    let token_str = target
        .token
        .as_str()
        .map_err(|_| ConnectorError::InvalidToken)?;
    let mut auth_buf = String::with_capacity("Bearer ".len() + token_str.len());
    auth_buf.push_str("Bearer ");
    auth_buf.push_str(token_str);
    let header_res = HeaderValue::from_str(&auth_buf);
    zero_string(&mut auth_buf);
    let mut auth_header = header_res.map_err(|_| ConnectorError::InvalidToken)?;
    auth_header.set_sensitive(true);
    req.headers_mut().insert(AUTHORIZATION, auth_header);
    Ok(req)
}

fn classify_ws_error(err: &WsError) -> ConnectorError {
    match err {
        WsError::Http(resp) => {
            let status = resp.status();
            if status.is_redirection() {
                ConnectorError::RedirectRejected(status.as_u16())
            } else {
                ConnectorError::HttpStatus(status.as_u16())
            }
        }
        WsError::ConnectionClosed | WsError::AlreadyClosed => ConnectorError::Closed,
        _ => ConnectorError::Transport,
    }
}

async fn send_bounded(
    ws: &mut WsStream,
    msg: Message,
    limit: Duration,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<(), ConnectorError> {
    tokio::select! {
        biased;
        _ = wait_shutdown(shutdown_rx) => Err(ConnectorError::Shutdown),
        res = timeout(limit, ws.send(msg)) => match res {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(ConnectorError::Transport),
            Err(_) => Err(ConnectorError::SendTimeout),
        }
    }
}

async fn close_quietly(ws: &mut WsStream, max_wait: Duration) {
    let frame = CloseFrame {
        code: CloseCode::Normal,
        reason: Default::default(),
    };
    let _ = timeout(max_wait, async {
        let _ = ws.send(Message::Close(Some(frame))).await;
        let _ = ws.flush().await;
    })
    .await;
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow_and_update() {
        return;
    }
    loop {
        if rx.changed().await.is_err() || *rx.borrow_and_update() {
            return;
        }
    }
}

struct ValidatedMeta {
    ws_url: String,
    tls: Option<Arc<rustls::ClientConfig>>,
    entry_ids: Vec<String>,
}

fn validate_target_into<F>(
    target: ConnectorTarget,
    config: &ConnectorConfig,
    env_lookup: F,
) -> Result<ValidatedTarget, ConnectorError>
where
    F: Fn(&str) -> Option<String>,
{
    let meta = validate_target_parts(&target, config, env_lookup)?;
    Ok(ValidatedTarget {
        ws_url: meta.ws_url,
        tls: meta.tls,
        tls_pin: target.tls_pin,
        token: target.token,
        host_id: target.host_id,
        entry_ids: meta.entry_ids,
    })
}

fn validate_target_parts<F>(
    target: &ConnectorTarget,
    config: &ConnectorConfig,
    env_lookup: F,
) -> Result<ValidatedMeta, ConnectorError>
where
    F: Fn(&str) -> Option<String>,
{
    if target.proxy.as_deref().is_some_and(|p| !p.is_empty()) {
        return Err(ConnectorError::UnsupportedProxy);
    }

    validate_token(&target.token)?;
    validate_host_id(&target.host_id)?;
    let entry_ids = validate_entry_ids(&target.entry_ids)?;

    if target.url.is_empty()
        || target.url.len() > MAX_URL_BYTES
        || target.url.contains('\\')
        || target
            .url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(ConnectorError::InvalidUrl);
    }

    let mut parsed = Url::parse(&target.url).map_err(|_| ConnectorError::InvalidUrl)?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(ConnectorError::InvalidUrl);
    }

    let host_str = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or(ConnectorError::InvalidUrl)?
        .to_owned();
    let is_loopback = is_literal_loopback_host(&host_str);

    let pin = target.tls_pin.as_deref();
    let (ws_scheme, tls) = match parsed.scheme() {
        "https" | "wss" => {
            let tls = super::target::pin::config(pin).ok_or(if pin.is_some() {
                ConnectorError::UnsupportedTlsPin
            } else {
                ConnectorError::InvalidConfig
            })?;
            ("wss", Some(Arc::new(tls)))
        }
        "http" | "ws" if config.allow_insecure_loopback && is_loopback && pin.is_none() => {
            ("ws", None)
        }
        _ => return Err(ConnectorError::UnsupportedScheme),
    };

    if config.check_env_proxy
        && !is_loopback
        && has_active_env_proxy(&host_str, parsed.port_or_known_default(), &env_lookup)
    {
        return Err(ConnectorError::UnsupportedProxy);
    }

    parsed
        .set_scheme(ws_scheme)
        .map_err(|()| ConnectorError::InvalidUrl)?;
    let base_path = parsed.path().trim_end_matches('/');
    let host_path = format!("{base_path}/v1/host");
    parsed.set_path(&host_path);
    let encoded_host_id: String =
        form_urlencoded::byte_serialize(target.host_id.as_bytes()).collect();
    parsed.set_query(Some(&format!("hostId={encoded_host_id}")));

    Ok(ValidatedMeta {
        ws_url: parsed.into(),
        tls,
        entry_ids,
    })
}

fn validate_token(token: &SecretBytes) -> Result<(), ConnectorError> {
    let raw = token.as_str().map_err(|_| ConnectorError::InvalidToken)?;
    if raw.is_empty()
        || raw.len() > MAX_TOKEN_BYTES
        || raw.bytes().any(|b| !(0x21..=0x7e).contains(&b))
    {
        return Err(ConnectorError::InvalidToken);
    }
    let mut probe = String::with_capacity("Bearer ".len() + raw.len());
    probe.push_str("Bearer ");
    probe.push_str(raw);
    let valid = HeaderValue::from_str(&probe).is_ok();
    zero_string(&mut probe);
    if valid {
        Ok(())
    } else {
        Err(ConnectorError::InvalidToken)
    }
}

fn validate_host_id(host_id: &str) -> Result<(), ConnectorError> {
    if host_id.is_empty()
        || host_id.len() > MAX_HOST_ID_BYTES
        || host_id.bytes().any(|b| !(0x21..=0x7e).contains(&b))
    {
        return Err(ConnectorError::InvalidHostId);
    }
    Ok(())
}

fn validate_entry_ids(entry_ids: &[String]) -> Result<Vec<String>, ConnectorError> {
    if entry_ids.len() > MAX_ENTRY_IDS {
        return Err(ConnectorError::InvalidEntryId);
    }
    let mut seen = HashSet::with_capacity(entry_ids.len());
    let mut out = Vec::with_capacity(entry_ids.len());
    for id in entry_ids {
        if !is_valid_entry_id(id) {
            return Err(ConnectorError::InvalidEntryId);
        }
        if seen.insert(id.as_str()) {
            out.push(id.clone());
        }
    }
    Ok(out)
}

fn is_valid_entry_id(id: &str) -> bool {
    (16..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_literal_loopback_host(host: &str) -> bool {
    if let Ok(v4) = host.parse::<Ipv4Addr>() {
        return v4.is_loopback();
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
        && let Ok(v6) = inner.parse::<Ipv6Addr>()
    {
        return v6.is_loopback();
    }
    false
}

pub(super) fn probe_allowed(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        is_literal_loopback_host(host)
            || !has_active_env_proxy(host, url.port_or_known_default(), &|k| {
                std::env::var(k).ok()
            })
    })
}

fn has_active_env_proxy<F>(host: &str, port: Option<u16>, env_lookup: &F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    const PROXY_VARS: [&str; 6] = [
        "WSS_PROXY",
        "wss_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ];
    let has_proxy = PROXY_VARS
        .iter()
        .any(|var| env_lookup(var).is_some_and(|v| !v.trim().is_empty()));
    if !has_proxy {
        return false;
    }
    let no_proxy = env_lookup("NO_PROXY")
        .or_else(|| env_lookup("no_proxy"))
        .unwrap_or_default();
    !is_no_proxy_match(host, port, &no_proxy)
}

fn is_no_proxy_match(host: &str, port: Option<u16>, no_proxy: &str) -> bool {
    let host_norm = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    for raw in no_proxy.split(',') {
        let entry = raw.trim().to_ascii_lowercase();
        if entry.is_empty() {
            continue;
        }
        if entry == "*" {
            return true;
        }
        let (pattern_host, pattern_port) = split_no_proxy_host_port(&entry);
        if let Some(p) = pattern_port
            && Some(p) != port
        {
            continue;
        }
        let bare = pattern_host.trim_start_matches('.');
        if bare.is_empty() {
            continue;
        }
        if host_norm == bare
            || host_norm
                .strip_suffix(bare)
                .is_some_and(|prefix| prefix.ends_with('.'))
        {
            return true;
        }
    }
    false
}

fn split_no_proxy_host_port(entry: &str) -> (&str, Option<u16>) {
    if let Some(rest) = entry.strip_prefix('[')
        && let Some((addr, after)) = rest.split_once(']')
    {
        let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
        return (addr, port);
    }
    if let Some((host, port_str)) = entry.rsplit_once(':')
        && !host.contains(':')
        && let Ok(port) = port_str.parse::<u16>()
    {
        return (host, Some(port));
    }
    (entry, None)
}
