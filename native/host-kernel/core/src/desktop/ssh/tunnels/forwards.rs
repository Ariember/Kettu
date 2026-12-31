//! Desktop-side session dev-server port forwarding (`ClientForwards`) and
//! protocol-safe HTTP/1.x header rewriting (`HttpForwardRewriter`).
//!
//! Adheres strictly to:
//! - `src/remote-host/client-forwards.ts`
//! - `src/remote-host/forward-http.ts`
//! - `src/shared/remote/streams.ts` (`forward.open`, `stream.end`, `stream.cancel`)

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::mux::HostGeneration;
use super::validate::parse_json_u64;

/// Minimum port tried directly before falling back to an ephemeral port (`MIN_PREFERRED_FORWARD_PORT`).
pub const MIN_PREFERRED_FORWARD_PORT: u16 = 1024;
/// Unacknowledged bytes a local connection may have in flight before pausing reads (`MAX_PENDING`).
pub const MAX_PENDING_BYTES: usize = 1024 * 1024;
/// Hard bound on queued host->local bytes per connection so inbound routing never blocks or OOMs.
const MAX_INBOUND_QUEUE_BYTES: usize = 2 * 1024 * 1024;
/// Timeout used by [`probe_loopback_port`] before conservatively treating a port as occupied.
const PROBE_TIMEOUT: Duration = Duration::from_millis(150);
/// Maximum ephemeral bind attempts when every OS-picked port is reserved.
const MAX_EPHEMERAL_ATTEMPTS: usize = 5;
const READ_BUFFER_BYTES: usize = 32 * 1024;
const WAKE_CONNECT_TIMEOUT: Duration = Duration::from_millis(100);

const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;
const MAX_CHUNK_LINE_BYTES: usize = 4 * 1024;
const HTTP_METHODS: &[&[u8]] = &[
    b"GET ",
    b"POST ",
    b"PUT ",
    b"DELETE ",
    b"PATCH ",
    b"HEAD ",
    b"OPTIONS ",
    b"CONNECT ",
    b"TRACE ",
];
const RESPONSE_PREFIX: &[u8] = b"HTTP/1.";

/// Target dev-server endpoint on the host (`BrowserForward`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BrowserForward {
    pub host: String,
    pub port: u16,
}

impl BrowserForward {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
        }
    }
}

/// Port mapping for a fallback listener whose local port differs from its remote port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForwardPortMapping {
    pub local_port: u16,
    pub remote_port: u16,
}

/// Result returned by [`ForwardTransport::send_bytes`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendBytesOutcome {
    /// Bytes were flushed synchronously; no separate [`ClientForwards::ack_bytes_sent`] needed.
    Sent,
    /// Bytes are buffered in flight; caller will report drain via [`ClientForwards::ack_bytes_sent`].
    Pending,
    /// Transport is disconnected; drop the connection.
    Disconnected,
}

/// Broker-owned transport hooks for control-lane `ClientForwards`.
pub trait ForwardTransport: Send + Sync + 'static {
    /// Sends `forward.open`, `stream.end`, or `stream.cancel`. Returns `false` when disconnected.
    fn send_json(&self, message: Value) -> bool;
    /// Sends a binary chunk for `stream`.
    fn send_bytes(&self, stream: u32, data: Vec<u8>) -> SendBytesOutcome;
    /// Allocates the next initiator odd stream ID (`1, 3, 5, ...`).
    fn next_stream(&self) -> u32;
}

/// Callback-backed [`ForwardTransport`] for direct broker integration.
pub struct CallbackForwardTransport<J, B, N> {
    send_json_fn: J,
    send_bytes_fn: B,
    next_stream_fn: N,
}

impl<J, B, N> CallbackForwardTransport<J, B, N>
where
    J: Fn(Value) -> bool + Send + Sync + 'static,
    B: Fn(u32, Vec<u8>) -> SendBytesOutcome + Send + Sync + 'static,
    N: Fn() -> u32 + Send + Sync + 'static,
{
    pub fn new(send_json_fn: J, send_bytes_fn: B, next_stream_fn: N) -> Self {
        Self {
            send_json_fn,
            send_bytes_fn,
            next_stream_fn,
        }
    }
}

impl<J, B, N> ForwardTransport for CallbackForwardTransport<J, B, N>
where
    J: Fn(Value) -> bool + Send + Sync + 'static,
    B: Fn(u32, Vec<u8>) -> SendBytesOutcome + Send + Sync + 'static,
    N: Fn() -> u32 + Send + Sync + 'static,
{
    fn send_json(&self, message: Value) -> bool {
        (self.send_json_fn)(message)
    }

    fn send_bytes(&self, stream: u32, data: Vec<u8>) -> SendBytesOutcome {
        (self.send_bytes_fn)(stream, data)
    }

    fn next_stream(&self) -> u32 {
        (self.next_stream_fn)()
    }
}

/// Options for [`ClientForwards`].
pub struct ClientForwardsOptions {
    pub transport: Arc<dyn ForwardTransport>,
    pub is_port_reserved: Option<Arc<dyn Fn(u16) -> bool + Send + Sync>>,
    pub probe_port: Option<Arc<dyn Fn(u16) -> bool + Send + Sync>>,
}

impl ClientForwardsOptions {
    pub fn new(transport: Arc<dyn ForwardTransport>) -> Self {
        Self {
            transport,
            is_port_reserved: None,
            probe_port: None,
        }
    }
}

/// Returns `true` when any local service is already accepting TCP connections on `port`
/// over IPv4 (`127.0.0.1`) or IPv6 (`::1`) loopback.
pub fn probe_loopback_port(port: u16) -> bool {
    let v6_handle =
        thread::spawn(move || probe_address(SocketAddr::from((Ipv6Addr::LOCALHOST, port))));
    let v4 = probe_address(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
    let v6 = v6_handle.join().unwrap_or(true);
    v4 || v6
}

fn probe_address(addr: SocketAddr) -> bool {
    match TcpStream::connect_timeout(&addr, PROBE_TIMEOUT) {
        Ok(stream) => {
            drop(stream);
            true
        }
        Err(err) => !is_free_probe_error(&err),
    }
}

fn is_free_probe_error(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::AddrNotAvailable
            | io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::HostUnreachable
    ) {
        return true;
    }
    #[cfg(windows)]
    {
        // WSAEAFNOSUPPORT (10047), WSAENETUNREACH (10051), WSAEHOSTUNREACH (10065),
        // WSAEADDRNOTAVAIL (10049), WSAECONNREFUSED (10061).
        if let Some(code) = err.raw_os_error()
            && matches!(code, 10047 | 10049 | 10051 | 10061 | 10065)
        {
            return true;
        }
    }
    #[cfg(unix)]
    {
        if let Some(code) = err.raw_os_error()
            && matches!(
                code,
                libc::EAFNOSUPPORT
                    | libc::EADDRNOTAVAIL
                    | libc::ENETUNREACH
                    | libc::EHOSTUNREACH
                    | libc::ECONNREFUSED
            )
        {
            return true;
        }
    }
    false
}

fn is_fallback_bind_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::AddrInUse
            | io::ErrorKind::PermissionDenied
            | io::ErrorKind::AddrNotAvailable
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ListenerKey {
    session_id: String,
    host: String,
    port: u16,
}

struct ListenerEntry {
    key: ListenerKey,
    forward: BrowserForward,
    state: Mutex<ListenerState>,
    ready_cv: Condvar,
    closed: AtomicBool,
    wake_exited: Mutex<bool>,
    accept_handle: Mutex<Option<JoinHandle<()>>>,
}

struct ListenerState {
    ready: bool,
    local_port: Option<u16>,
}

impl ListenerEntry {
    fn stop(&self) {
        let local_port = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let p = st.local_port.take();
            st.ready = true;
            self.closed.store(true, Ordering::Release);
            self.ready_cv.notify_all();
            p
        };

        if let Some(port) = local_port {
            let exited = self.wake_exited.lock().unwrap_or_else(|e| e.into_inner());
            if !*exited {
                let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
                let _ = TcpStream::connect_timeout(&addr, WAKE_CONNECT_TIMEOUT);
            }
        }

        let handle = self
            .accept_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(h) = handle {
            let _ = h.join();
        }
    }
}

enum InboundItem {
    Data(Vec<u8>),
    End,
    Drop,
}

struct LocalConnection {
    key: ListenerKey,
    socket: TcpStream,
    rewriter: Option<Mutex<HttpForwardRewriter>>,
    flow: Mutex<LocalFlowState>,
    flow_cv: Condvar,
    inbound: Mutex<InboundQueueState>,
    inbound_cv: Condvar,
}

struct LocalFlowState {
    pending: usize,
    sent_end: bool,
    got_end: bool,
    reader_done: bool,
    writer_done: bool,
    quiet: bool,
    dropped: bool,
}

struct InboundQueueState {
    queue: VecDeque<InboundItem>,
    queued_bytes: usize,
    closed: bool,
}

impl LocalConnection {
    fn enqueue_inbound(&self, item: InboundItem) -> bool {
        let mut st = self.inbound.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            return false;
        }
        match &item {
            InboundItem::Data(bytes) => {
                if st
                    .queued_bytes
                    .checked_add(bytes.len())
                    .is_none_or(|n| n > MAX_INBOUND_QUEUE_BYTES)
                {
                    st.closed = true;
                    st.queue.clear();
                    st.queue.push_back(InboundItem::Drop);
                    self.inbound_cv.notify_all();
                    return false;
                }
                st.queued_bytes += bytes.len();
                st.queue.push_back(item);
            }
            InboundItem::End => {
                st.queue.push_back(InboundItem::End);
            }
            InboundItem::Drop => {
                st.closed = true;
                st.queue.clear();
                st.queue.push_back(InboundItem::Drop);
            }
        }
        self.inbound_cv.notify_all();
        true
    }

    fn drop_quiet(&self) {
        {
            let mut flow = self.flow.lock().unwrap_or_else(|e| e.into_inner());
            flow.quiet = true;
            flow.dropped = true;
            self.flow_cv.notify_all();
        }
        let _ = self.enqueue_inbound(InboundItem::Drop);
        let _ = self.socket.shutdown(Shutdown::Both);
    }

    fn wait_for_send_window(&self) -> bool {
        let mut flow = self.flow.lock().unwrap_or_else(|e| e.into_inner());
        while flow.pending > MAX_PENDING_BYTES && !flow.dropped {
            flow = self.flow_cv.wait(flow).unwrap_or_else(|e| e.into_inner());
        }
        !flow.dropped
    }

    fn add_pending(&self, bytes: usize) {
        let mut flow = self.flow.lock().unwrap_or_else(|e| e.into_inner());
        flow.pending = flow.pending.saturating_add(bytes);
    }

    fn ack_pending(&self, bytes: usize) {
        let mut flow = self.flow.lock().unwrap_or_else(|e| e.into_inner());
        flow.pending = flow.pending.saturating_sub(bytes);
        if flow.pending <= MAX_PENDING_BYTES {
            self.flow_cv.notify_all();
        }
    }
}

struct ForwardsInner {
    options: ClientForwardsOptions,
    state: Mutex<ForwardsState>,
}

struct ForwardsState {
    listeners: HashMap<ListenerKey, Arc<ListenerEntry>>,
    locals: HashMap<u32, Arc<LocalConnection>>,
}

/// Manages session dev-server loopback listeners over a single host control channel.
pub struct ClientForwards {
    inner: Arc<ForwardsInner>,
}

impl ClientForwards {
    pub fn new(options: ClientForwardsOptions) -> Self {
        Self {
            inner: Arc::new(ForwardsInner {
                options,
                state: Mutex::new(ForwardsState {
                    listeners: HashMap::new(),
                    locals: HashMap::new(),
                }),
            }),
        }
    }

    /// Whether any listener or active forwarded connection exists.
    pub fn has_active(&self) -> bool {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        !state.listeners.is_empty() || !state.locals.is_empty()
    }

    /// Binds (or reuses) a local `127.0.0.1` port reaching `forward` for `session_id`.
    /// Prefers `forward.port` when >= 1024, not reserved, and free on IPv4/IPv6 loopback;
    /// otherwise falls back cleanly to an ephemeral port.
    pub fn listen(
        &self,
        session_id: &str,
        forward: BrowserForward,
        reserved_ports: &[u16],
    ) -> Option<u16> {
        let key = ListenerKey {
            session_id: session_id.to_string(),
            host: forward.host.clone(),
            port: forward.port,
        };

        let existing = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(known) = state.listeners.get(&key) {
                Some(Arc::clone(known))
            } else {
                let entry = Arc::new(ListenerEntry {
                    key: key.clone(),
                    forward: forward.clone(),
                    state: Mutex::new(ListenerState {
                        ready: false,
                        local_port: None,
                    }),
                    ready_cv: Condvar::new(),
                    closed: AtomicBool::new(false),
                    wake_exited: Mutex::new(false),
                    accept_handle: Mutex::new(None),
                });
                state.listeners.insert(key.clone(), Arc::clone(&entry));
                drop(state);
                return self.start_listener(entry, reserved_ports);
            }
        };

        if let Some(known) = existing {
            let mut st = known.state.lock().unwrap_or_else(|e| e.into_inner());
            while !st.ready {
                st = known.ready_cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            return st.local_port;
        }
        None
    }

    /// Closes all listeners and connections for `session_id`, emitting `stream.cancel`.
    pub fn close(&self, session_id: &str) {
        let (key_set, listeners_to_stop) = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<ListenerKey> = state
                .listeners
                .keys()
                .filter(|k| k.session_id == session_id)
                .cloned()
                .collect();
            let key_set: HashSet<ListenerKey> = keys.iter().cloned().collect();
            let listeners: Vec<Arc<ListenerEntry>> = keys
                .into_iter()
                .filter_map(|k| state.listeners.remove(&k))
                .collect();
            for listener in &listeners {
                listener.closed.store(true, Ordering::Release);
            }
            (key_set, listeners)
        };

        // Stop listeners first so no new socket can register after we sweep `locals`.
        for listener in listeners_to_stop {
            listener.stop();
        }

        let locals_to_cancel: Vec<(u32, Arc<LocalConnection>)> = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let stream_ids: Vec<u32> = state
                .locals
                .iter()
                .filter(|(_, local)| {
                    key_set.contains(&local.key) || local.key.session_id == session_id
                })
                .map(|(&id, _)| id)
                .collect();
            stream_ids
                .into_iter()
                .filter_map(|id| state.locals.remove(&id).map(|c| (id, c)))
                .collect()
        };

        for (stream, local) in locals_to_cancel {
            let _ = self.inner.options.transport.send_json(json!({
                "type": "stream.cancel",
                "stream": stream,
            }));
            local.drop_quiet();
        }
    }

    /// Delivers bytes from the host to a local socket. Returns `false` if `stream` is unknown.
    pub fn bytes(&self, stream: u32, data: &[u8]) -> bool {
        let local = {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.locals.get(&stream).cloned()
        };
        let Some(local) = local else {
            return false;
        };
        {
            let flow = local.flow.lock().unwrap_or_else(|e| e.into_inner());
            if flow.got_end {
                return true;
            }
        }
        let chunks = match &local.rewriter {
            None => {
                if data.is_empty() {
                    Vec::new()
                } else {
                    vec![data.to_vec()]
                }
            }
            Some(rw) => {
                let mut guard = rw.lock().unwrap_or_else(|e| e.into_inner());
                guard.host_to_client(data)
            }
        };
        for chunk in chunks {
            if !chunk.is_empty() && !local.enqueue_inbound(InboundItem::Data(chunk)) {
                self.drop_stream(stream);
                break;
            }
        }
        true
    }

    /// Delivers a host `stream.end` or `stream.cancel` control message. Returns `false` if unmatched.
    pub fn message(&self, value: &Value) -> bool {
        let Some(obj) = value.as_object() else {
            return false;
        };
        let Some(msg_type) = obj.get("type").and_then(Value::as_str) else {
            return false;
        };
        if msg_type != "stream.end" && msg_type != "stream.cancel" {
            return false;
        }
        let Some(stream_num) = parse_json_u64(obj.get("stream")) else {
            return false;
        };
        let Ok(stream) = u32::try_from(stream_num) else {
            return false;
        };
        let local = {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.locals.get(&stream).cloned()
        };
        let Some(local) = local else {
            return false;
        };

        if msg_type == "stream.end" {
            {
                let mut flow = local.flow.lock().unwrap_or_else(|e| e.into_inner());
                flow.got_end = true;
            }
            if let Some(rw) = &local.rewriter {
                let flushed = {
                    let mut guard = rw.lock().unwrap_or_else(|e| e.into_inner());
                    guard.flush_host_to_client()
                };
                for chunk in flushed {
                    if !chunk.is_empty() && !local.enqueue_inbound(InboundItem::Data(chunk)) {
                        self.drop_stream(stream);
                        return true;
                    }
                }
            }
            let _ = local.enqueue_inbound(InboundItem::End);
        } else {
            self.drop_stream(stream);
        }
        true
    }

    /// Reports that `bytes` previously returned as [`SendBytesOutcome::Pending`] have drained.
    pub fn ack_bytes_sent(&self, stream: u32, bytes: usize) {
        let local = {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.locals.get(&stream).cloned()
        };
        if let Some(local) = local {
            local.ack_pending(bytes);
        }
    }

    /// Drops all active local connections quietly when the host link disconnects.
    pub fn drop_connections(&self) {
        let locals: Vec<Arc<LocalConnection>> = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.locals.drain().map(|(_, c)| c).collect()
        };
        for local in locals {
            local.drop_quiet();
        }
    }

    /// Drops all active connections and stops every listener.
    pub fn close_all(&self) {
        self.drop_connections();
        let listeners: Vec<Arc<ListenerEntry>> = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let drained: Vec<Arc<ListenerEntry>> =
                state.listeners.drain().map(|(_, l)| l).collect();
            for l in &drained {
                l.closed.store(true, Ordering::Release);
            }
            drained
        };
        for listener in listeners {
            listener.stop();
        }
        // Sweep any connection accepted while listeners were shutting down.
        self.drop_connections();
    }

    fn drop_stream(&self, stream: u32) {
        let removed = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.locals.remove(&stream)
        };
        if let Some(local) = removed {
            local.drop_quiet();
        }
    }

    fn is_reserved(&self, port: u16, reserved_ports: &[u16]) -> bool {
        reserved_ports.contains(&port)
            || self
                .inner
                .options
                .is_port_reserved
                .as_ref()
                .is_some_and(|f| f(port))
    }

    fn can_try_preferred(
        &self,
        entry: &Arc<ListenerEntry>,
        port: u16,
        reserved_ports: &[u16],
    ) -> bool {
        if port < MIN_PREFERRED_FORWARD_PORT {
            return false;
        }
        if self.is_reserved(port, reserved_ports) {
            return false;
        }
        {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            for existing in state.listeners.values() {
                if !Arc::ptr_eq(existing, entry) {
                    let st = existing.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.local_port == Some(port) {
                        return false;
                    }
                }
            }
        }
        let occupied = match &self.inner.options.probe_port {
            Some(probe) => probe(port),
            None => probe_loopback_port(port),
        };
        !occupied
    }

    fn start_listener(&self, entry: Arc<ListenerEntry>, reserved_ports: &[u16]) -> Option<u16> {
        let preferred = entry.forward.port;
        let try_preferred = self.can_try_preferred(&entry, preferred, reserved_ports);
        if entry.closed.load(Ordering::Acquire) {
            self.finish_failed(&entry);
            return None;
        }

        if try_preferred {
            match bind_loopback(preferred) {
                Ok((listener, port)) => return self.finish_bind(entry, listener, port),
                Err(err) if is_fallback_bind_error(&err) => {}
                Err(_) => {}
            }
        }
        if entry.closed.load(Ordering::Acquire) {
            self.finish_failed(&entry);
            return None;
        }

        for _ in 0..MAX_EPHEMERAL_ATTEMPTS {
            let Ok((listener, port)) = bind_loopback(0) else {
                break;
            };
            if !self.is_reserved(port, reserved_ports) {
                return self.finish_bind(entry, listener, port);
            }
            drop(listener);
            if entry.closed.load(Ordering::Acquire) {
                break;
            }
        }

        self.finish_failed(&entry);
        None
    }

    fn finish_failed(&self, entry: &Arc<ListenerEntry>) {
        {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if state
                .listeners
                .get(&entry.key)
                .is_some_and(|cur| Arc::ptr_eq(cur, entry))
            {
                state.listeners.remove(&entry.key);
            }
        }
        let mut st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
        st.ready = true;
        st.local_port = None;
        entry.ready_cv.notify_all();
    }

    fn finish_bind(
        &self,
        entry: Arc<ListenerEntry>,
        listener: TcpListener,
        port: u16,
    ) -> Option<u16> {
        let still_registered = {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            !entry.closed.load(Ordering::Acquire)
                && state
                    .listeners
                    .get(&entry.key)
                    .is_some_and(|cur| Arc::ptr_eq(cur, &entry))
        };
        if !still_registered {
            drop(listener);
            self.finish_failed(&entry);
            return None;
        }

        let accept_entry = Arc::clone(&entry);
        let accept_inner = Arc::clone(&self.inner);
        let Ok(handle) = thread::Builder::new()
            .name(format!("oinas-fwd-{}", port))
            .spawn(move || run_forward_accept_loop(listener, accept_entry, accept_inner, port))
        else {
            self.finish_failed(&entry);
            return None;
        };
        *entry
            .accept_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(handle);

        {
            let mut st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            st.local_port = Some(port);
            st.ready = true;
            entry.ready_cv.notify_all();
        }
        Some(port)
    }
}

impl Drop for ClientForwards {
    fn drop(&mut self) {
        self.close_all();
    }
}

/// Generation-scoped router over multiple [`ClientForwards`] instances keyed by `(host_id, generation)`.
pub struct GenerationClientForwards {
    by_gen: Mutex<HashMap<HostGeneration, Arc<ClientForwards>>>,
}

impl Default for GenerationClientForwards {
    fn default() -> Self {
        Self::new()
    }
}

impl GenerationClientForwards {
    pub fn new() -> Self {
        Self {
            by_gen: Mutex::new(HashMap::new()),
        }
    }

    /// Registers a `ClientForwards` instance for `(host_id, generation)`, closing any older generation for `host_id`.
    pub fn register(&self, host_id: &str, generation: u64, forwards: Arc<ClientForwards>) {
        let stale: Vec<Arc<ClientForwards>> = {
            let mut map = self.by_gen.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<HostGeneration> = map
                .keys()
                .filter(|k| k.host_id == host_id)
                .cloned()
                .collect();
            let mut out = Vec::new();
            for k in keys {
                if let Some(old) = map.remove(&k) {
                    out.push(old);
                }
            }
            map.insert(HostGeneration::new(host_id, generation), forwards);
            out
        };
        for old in stale {
            old.close_all();
        }
    }

    pub fn get(&self, host_id: &str, generation: u64) -> Option<Arc<ClientForwards>> {
        let map = self.by_gen.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&HostGeneration::new(host_id, generation)).cloned()
    }

    pub fn route_json(&self, host_id: &str, generation: u64, value: &Value) -> bool {
        self.get(host_id, generation)
            .is_some_and(|f| f.message(value))
    }

    pub fn route_bytes(&self, host_id: &str, generation: u64, stream: u32, data: &[u8]) -> bool {
        self.get(host_id, generation)
            .is_some_and(|f| f.bytes(stream, data))
    }

    pub fn drop_host_connections(&self, host_id: &str) {
        let list: Vec<Arc<ClientForwards>> = {
            let map = self.by_gen.lock().unwrap_or_else(|e| e.into_inner());
            map.iter()
                .filter(|(k, _)| k.host_id == host_id)
                .map(|(_, f)| Arc::clone(f))
                .collect()
        };
        for f in list {
            f.drop_connections();
        }
    }

    pub fn close_host(&self, host_id: &str) {
        let removed: Vec<Arc<ClientForwards>> = {
            let mut map = self.by_gen.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<HostGeneration> = map
                .keys()
                .filter(|k| k.host_id == host_id)
                .cloned()
                .collect();
            keys.into_iter().filter_map(|k| map.remove(&k)).collect()
        };
        for f in removed {
            f.close_all();
        }
    }

    pub fn close_all(&self) {
        let removed: Vec<Arc<ClientForwards>> = {
            let mut map = self.by_gen.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, f)| f).collect()
        };
        for f in removed {
            f.close_all();
        }
    }
}

fn bind_loopback(port: u16) -> io::Result<(TcpListener, u16)> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))?;
    let bound = listener.local_addr()?.port();
    Ok((listener, bound))
}

fn remapped_ports_for_session(inner: &ForwardsInner, session_id: &str) -> Vec<ForwardPortMapping> {
    let listeners: Vec<Arc<ListenerEntry>> = {
        let state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .listeners
            .values()
            .filter(|l| l.key.session_id == session_id)
            .cloned()
            .collect()
    };
    let mut mappings = Vec::new();
    for listener in listeners {
        let local_port = listener
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .local_port;
        if let Some(lp) = local_port
            && lp != listener.forward.port
        {
            mappings.push(ForwardPortMapping {
                local_port: lp,
                remote_port: listener.forward.port,
            });
        }
    }
    mappings
}

fn run_forward_accept_loop(
    listener: TcpListener,
    entry: Arc<ListenerEntry>,
    inner: Arc<ForwardsInner>,
    local_port: u16,
) {
    loop {
        match listener.accept() {
            Ok((socket, _)) => {
                if entry.closed.load(Ordering::Acquire) {
                    drop(socket);
                    break;
                }
                accept_forward_connection(socket, &entry, &inner, local_port);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    let mut exited = entry.wake_exited.lock().unwrap_or_else(|e| e.into_inner());
    *exited = true;
    drop(listener);
}

fn accept_forward_connection(
    socket: TcpStream,
    entry: &Arc<ListenerEntry>,
    inner: &Arc<ForwardsInner>,
    local_port: u16,
) {
    let stream = inner.options.transport.next_stream();
    let open = json!({
        "type": "forward.open",
        "stream": stream,
        "sessionId": entry.key.session_id,
        "host": entry.forward.host,
        "port": entry.forward.port,
    });
    if !inner.options.transport.send_json(open) {
        drop(socket);
        return;
    }

    let needs_rewrite = local_port != entry.forward.port
        || !remapped_ports_for_session(inner, &entry.key.session_id).is_empty();
    let rewriter = if needs_rewrite {
        let weak_inner = Arc::downgrade(inner);
        let session_id = entry.key.session_id.clone();
        let mappings_fn: Arc<dyn Fn() -> Vec<ForwardPortMapping> + Send + Sync> =
            Arc::new(move || {
                weak_inner
                    .upgrade()
                    .map(|i| remapped_ports_for_session(&i, &session_id))
                    .unwrap_or_default()
            });
        Some(Mutex::new(HttpForwardRewriter::new(
            local_port,
            entry.forward.port,
            mappings_fn,
        )))
    } else {
        None
    };

    let Ok(socket_ref) = socket.try_clone() else {
        let _ = inner.options.transport.send_json(json!({
            "type": "stream.cancel",
            "stream": stream,
        }));
        return;
    };
    let Ok(mut socket_write) = socket.try_clone() else {
        let _ = inner.options.transport.send_json(json!({
            "type": "stream.cancel",
            "stream": stream,
        }));
        return;
    };

    let local = Arc::new(LocalConnection {
        key: entry.key.clone(),
        socket: socket_ref,
        rewriter,
        flow: Mutex::new(LocalFlowState {
            pending: 0,
            sent_end: false,
            got_end: false,
            reader_done: false,
            writer_done: false,
            quiet: false,
            dropped: false,
        }),
        flow_cv: Condvar::new(),
        inbound: Mutex::new(InboundQueueState {
            queue: VecDeque::new(),
            queued_bytes: 0,
            closed: false,
        }),
        inbound_cv: Condvar::new(),
    });

    {
        let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.locals.insert(stream, Arc::clone(&local));
    }

    // Dedicated writer thread drains inbound host->local queue without blocking broker routing.
    let writer_local = Arc::clone(&local);
    let writer_inner = Arc::clone(inner);
    let _ = thread::Builder::new()
        .name(format!("oinas-fwd-w-{stream}"))
        .spawn(move || {
            loop {
                let item = {
                    let mut st = writer_local
                        .inbound
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    while st.queue.is_empty() && !st.closed {
                        st = writer_local
                            .inbound_cv
                            .wait(st)
                            .unwrap_or_else(|e| e.into_inner());
                    }
                    match st.queue.pop_front() {
                        Some(InboundItem::Data(bytes)) => {
                            st.queued_bytes = st.queued_bytes.saturating_sub(bytes.len());
                            InboundItem::Data(bytes)
                        }
                        Some(other) => other,
                        None => InboundItem::Drop,
                    }
                };
                match item {
                    InboundItem::Data(bytes) => {
                        if socket_write.write_all(&bytes).is_err() {
                            drop_local_from_inner(&writer_inner, stream, &writer_local);
                            break;
                        }
                    }
                    InboundItem::End => {
                        let _ = socket_write.shutdown(Shutdown::Write);
                        let both_done = {
                            let mut flow =
                                writer_local.flow.lock().unwrap_or_else(|e| e.into_inner());
                            flow.writer_done = true;
                            flow.reader_done
                        };
                        if both_done {
                            remove_local_if_same(&writer_inner, stream, &writer_local);
                        }
                        break;
                    }
                    InboundItem::Drop => {
                        {
                            let mut flow =
                                writer_local.flow.lock().unwrap_or_else(|e| e.into_inner());
                            flow.writer_done = true;
                        }
                        let _ = socket_write.shutdown(Shutdown::Both);
                        break;
                    }
                }
            }
        });

    // Reader thread pumps local->host with bounded `MAX_PENDING_BYTES` backpressure.
    let reader_local = Arc::clone(&local);
    let reader_inner = Arc::clone(inner);
    let _ = thread::Builder::new()
        .name(format!("oinas-fwd-r-{stream}"))
        .spawn(move || run_forward_reader(socket, stream, reader_local, reader_inner));
}

fn remove_local_if_same(inner: &ForwardsInner, stream: u32, local: &Arc<LocalConnection>) -> bool {
    let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if state
        .locals
        .get(&stream)
        .is_some_and(|cur| Arc::ptr_eq(cur, local))
    {
        state.locals.remove(&stream);
        true
    } else {
        false
    }
}

fn drop_local_from_inner(inner: &ForwardsInner, stream: u32, local: &Arc<LocalConnection>) {
    remove_local_if_same(inner, stream, local);
    local.drop_quiet();
}

fn run_forward_reader(
    mut socket: TcpStream,
    stream: u32,
    local: Arc<LocalConnection>,
    inner: Arc<ForwardsInner>,
) {
    let _ = socket.set_nodelay(true);
    let mut buf = vec![0u8; READ_BUFFER_BYTES];

    let send_chunk = |chunk: Vec<u8>| -> bool {
        if chunk.is_empty() {
            return true;
        }
        let len = chunk.len();
        match inner.options.transport.send_bytes(stream, chunk) {
            SendBytesOutcome::Sent => true,
            SendBytesOutcome::Pending => {
                local.add_pending(len);
                local.wait_for_send_window()
            }
            SendBytesOutcome::Disconnected => {
                drop_local_from_inner(&inner, stream, &local);
                false
            }
        }
    };

    let mut clean_eof = false;
    loop {
        if !local.wait_for_send_window() {
            break;
        }
        match socket.read(&mut buf) {
            Ok(0) => {
                if let Some(rw) = &local.rewriter {
                    let flushed = {
                        let mut guard = rw.lock().unwrap_or_else(|e| e.into_inner());
                        guard.flush_client_to_host()
                    };
                    for chunk in flushed {
                        if !send_chunk(chunk) {
                            return;
                        }
                    }
                }
                let still_active = {
                    let state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    state
                        .locals
                        .get(&stream)
                        .is_some_and(|cur| Arc::ptr_eq(cur, &local))
                };
                if still_active {
                    {
                        let mut flow = local.flow.lock().unwrap_or_else(|e| e.into_inner());
                        flow.sent_end = true;
                        flow.reader_done = true;
                    }
                    let _ = inner.options.transport.send_json(json!({
                        "type": "stream.end",
                        "stream": stream,
                    }));
                }
                clean_eof = true;
                break;
            }
            Ok(n) => {
                let data = &buf[..n];
                let chunks = match &local.rewriter {
                    None => vec![data.to_vec()],
                    Some(rw) => {
                        let mut guard = rw.lock().unwrap_or_else(|e| e.into_inner());
                        guard.client_to_host(data)
                    }
                };
                for chunk in chunks {
                    if !send_chunk(chunk) {
                        return;
                    }
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    if clean_eof {
        // Keep the stream registered while the remote host may still be streaming its response.
        let both_done = {
            let flow = local.flow.lock().unwrap_or_else(|e| e.into_inner());
            flow.writer_done
        };
        if both_done {
            remove_local_if_same(&inner, stream, &local);
        }
        return;
    }

    let should_cancel = {
        let removed = remove_local_if_same(&inner, stream, &local);
        let mut flow = local.flow.lock().unwrap_or_else(|e| e.into_inner());
        flow.reader_done = true;
        if removed {
            !flow.quiet && !(flow.sent_end && flow.got_end)
        } else {
            false
        }
    };
    let _ = local.enqueue_inbound(InboundItem::Drop);
    if should_cancel {
        let _ = inner.options.transport.send_json(json!({
            "type": "stream.cancel",
            "stream": stream,
        }));
    }
}

// ============================================================================
// HTTP/1.x Header Rewriter (matching `src/remote-host/forward-http.ts`)
// ============================================================================

fn is_loopback_http_name(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    lower == "localhost"
        || lower == "127.0.0.1"
        || lower == "[::1]"
        || lower.ends_with(".localhost")
}

fn default_http_port(scheme: &str) -> u16 {
    if scheme.eq_ignore_ascii_case("https") {
        443
    } else {
        80
    }
}

fn format_origin(scheme: &str, host: &str, port: u16) -> String {
    if port == default_http_port(scheme) {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:{port}")
    }
}

fn format_host(host: &str, port: u16) -> String {
    if port == 80 {
        host.to_string()
    } else {
        format!("{host}:{port}")
    }
}

fn parse_host_and_port(value: &str) -> Option<(&str, u16)> {
    let trimmed = value.trim();
    if let Some(rest) = trimmed.strip_prefix("[::1]:") {
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        return rest.parse::<u16>().ok().map(|p| ("[::1]", p));
    }
    let (host, port_text) = trimmed.rsplit_once(':')?;
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        || port_text.is_empty()
        || !port_text.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    port_text.parse::<u16>().ok().map(|p| (host, p))
}

fn parse_http_origin_prefix(
    value: &str,
    prefix_only: bool,
) -> Option<(&str, &str, Option<u16>, &str)> {
    let trimmed = value.trim();
    let (scheme, rest) = if let Some(r) = trimmed
        .get(..7)
        .filter(|s| s.eq_ignore_ascii_case("http://"))
    {
        (&r[..4], &trimmed[7..])
    } else if let Some(r) = trimmed
        .get(..8)
        .filter(|s| s.eq_ignore_ascii_case("https://"))
    {
        (&r[..5], &trimmed[8..])
    } else {
        return None;
    };

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let suffix = &rest[authority_end..];
    if !prefix_only && !suffix.is_empty() {
        return None;
    }

    let (host, port) = if let Some(after_v6) = authority.strip_prefix("[::1]") {
        if after_v6.is_empty() {
            ("[::1]", None)
        } else if let Some(p_text) = after_v6.strip_prefix(':') {
            if p_text.is_empty() || !p_text.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            ("[::1]", Some(p_text.parse::<u16>().ok()?))
        } else {
            return None;
        }
    } else if let Some((h, p_text)) = authority.rsplit_once(':') {
        if h.is_empty()
            || !h
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            || p_text.is_empty()
            || !p_text.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        (h, Some(p_text.parse::<u16>().ok()?))
    } else {
        if authority.is_empty()
            || !authority
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return None;
        }
        (authority, None)
    };

    Some((scheme, host, port, suffix))
}

fn rewrite_host_value(value: &str, local_port: u16, remote_port: u16) -> String {
    if local_port == remote_port {
        return value.to_string();
    }
    let Some((host, port)) = parse_host_and_port(value) else {
        return value.to_string();
    };
    if !is_loopback_http_name(host) || port != local_port {
        return value.to_string();
    }
    format_host(host, remote_port)
}

fn rewrite_local_origin_to_remote(
    value: &str,
    mappings: &[ForwardPortMapping],
    prefix_only: bool,
) -> String {
    let Some((scheme, host, port_opt, suffix)) = parse_http_origin_prefix(value, prefix_only)
    else {
        return value.to_string();
    };
    if !is_loopback_http_name(host) {
        return value.to_string();
    }
    let port = port_opt.unwrap_or_else(|| default_http_port(scheme));
    let Some(mapping) = mappings
        .iter()
        .find(|m| m.local_port == port && m.local_port != m.remote_port)
    else {
        return value.to_string();
    };
    let rewritten = format_origin(scheme, host, mapping.remote_port);
    if prefix_only {
        format!("{rewritten}{suffix}")
    } else {
        rewritten
    }
}

fn rewrite_remote_origin_to_local(
    value: &str,
    mappings: &[ForwardPortMapping],
    prefix_only: bool,
) -> String {
    let Some((scheme, host, port_opt, suffix)) = parse_http_origin_prefix(value, prefix_only)
    else {
        return value.to_string();
    };
    if !is_loopback_http_name(host) {
        return value.to_string();
    }
    let port = port_opt.unwrap_or_else(|| default_http_port(scheme));
    let Some(mapping) = mappings
        .iter()
        .find(|m| m.remote_port == port && m.local_port != m.remote_port)
    else {
        return value.to_string();
    };
    let rewritten = format_origin(scheme, host, mapping.local_port);
    if prefix_only {
        format!("{rewritten}{suffix}")
    } else {
        rewritten
    }
}

fn latin1_to_string(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

fn string_to_latin1(s: &str) -> Vec<u8> {
    s.chars().map(|c| (c as u32 & 0xff) as u8).collect()
}

struct RewrittenRequestHead {
    head: Vec<u8>,
    method: String,
    upgrade: bool,
    chunked: bool,
    content_length: Option<usize>,
    has_unknown_transfer_encoding: bool,
}

fn rewrite_request_headers(
    raw_head: &[u8],
    local_port: u16,
    remote_port: u16,
    mappings: &[ForwardPortMapping],
) -> RewrittenRequestHead {
    let text = latin1_to_string(raw_head);
    let lines: Vec<&str> = text.split("\r\n").collect();
    let request_line = lines.first().copied().unwrap_or("");
    let method = request_line
        .split_once(' ')
        .map_or(request_line, |(m, _)| m)
        .to_string();

    let mut upgrade = method == "CONNECT";
    let mut chunked = false;
    let mut has_transfer_encoding = false;
    let mut content_length = None;

    let mut out_lines = Vec::with_capacity(lines.len());
    out_lines.push(request_line.to_string());
    for &line in lines.iter().skip(1) {
        let Some((name, raw_value)) = line.split_once(':') else {
            out_lines.push(line.to_string());
            continue;
        };
        if name.is_empty() {
            out_lines.push(line.to_string());
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let trimmed = raw_value.trim();

        if lower == "upgrade" && !trimmed.is_empty() {
            upgrade = true;
        } else if lower == "connection"
            && trimmed
                .split(',')
                .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
        {
            upgrade = true;
        } else if lower == "transfer-encoding" {
            has_transfer_encoding = true;
            if trimmed
                .split(',')
                .any(|t| t.trim().eq_ignore_ascii_case("chunked"))
            {
                chunked = true;
            }
        } else if lower == "content-length"
            && !trimmed.is_empty()
            && trimmed.bytes().all(|b| b.is_ascii_digit())
            && let Ok(parsed) = trimmed.parse::<usize>()
        {
            content_length = Some(parsed);
        }

        let updated = match lower.as_str() {
            "host" => rewrite_host_value(trimmed, local_port, remote_port),
            "origin" => rewrite_local_origin_to_remote(trimmed, mappings, false),
            "referer" => rewrite_local_origin_to_remote(trimmed, mappings, true),
            _ => trimmed.to_string(),
        };

        if updated == trimmed {
            out_lines.push(line.to_string());
        } else {
            out_lines.push(format!("{name}: {updated}"));
        }
    }

    let joined = format!("{}\r\n\r\n", out_lines.join("\r\n"));
    RewrittenRequestHead {
        head: string_to_latin1(&joined),
        method,
        upgrade,
        chunked,
        content_length,
        has_unknown_transfer_encoding: has_transfer_encoding && !chunked,
    }
}

struct RewrittenResponseHead {
    head: Vec<u8>,
    status: u16,
    chunked: bool,
    content_length: Option<usize>,
    has_unknown_transfer_encoding: bool,
}

fn rewrite_response_headers(
    raw_head: &[u8],
    mappings: &[ForwardPortMapping],
) -> RewrittenResponseHead {
    let text = latin1_to_string(raw_head);
    let lines: Vec<&str> = text.split("\r\n").collect();
    let status_line = lines.first().copied().unwrap_or("");
    let status = parse_status_code(status_line);

    let mut chunked = false;
    let mut has_transfer_encoding = false;
    let mut content_length = None;

    let mut out_lines = Vec::with_capacity(lines.len());
    out_lines.push(status_line.to_string());
    for &line in lines.iter().skip(1) {
        let Some((name, raw_value)) = line.split_once(':') else {
            out_lines.push(line.to_string());
            continue;
        };
        if name.is_empty() {
            out_lines.push(line.to_string());
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let trimmed = raw_value.trim();

        if lower == "transfer-encoding" {
            has_transfer_encoding = true;
            if trimmed
                .split(',')
                .any(|t| t.trim().eq_ignore_ascii_case("chunked"))
            {
                chunked = true;
            }
        } else if lower == "content-length"
            && !trimmed.is_empty()
            && trimmed.bytes().all(|b| b.is_ascii_digit())
            && let Ok(parsed) = trimmed.parse::<usize>()
        {
            content_length = Some(parsed);
        }

        let updated = match lower.as_str() {
            "access-control-allow-origin" => {
                rewrite_remote_origin_to_local(trimmed, mappings, false)
            }
            "location" => rewrite_remote_origin_to_local(trimmed, mappings, true),
            _ => trimmed.to_string(),
        };

        if updated == trimmed {
            out_lines.push(line.to_string());
        } else {
            out_lines.push(format!("{name}: {updated}"));
        }
    }

    let joined = format!("{}\r\n\r\n", out_lines.join("\r\n"));
    RewrittenResponseHead {
        head: string_to_latin1(&joined),
        status,
        chunked,
        content_length,
        has_unknown_transfer_encoding: has_transfer_encoding && !chunked,
    }
}

fn parse_status_code(status_line: &str) -> u16 {
    let Some(rest) = status_line.strip_prefix("HTTP/1.") else {
        return 0;
    };
    let mut chars = rest.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_digit()) {
        return 0;
    }
    let after = chars.as_str().trim_start_matches([' ', '\t']);
    if after.len() < 3 {
        return 0;
    }
    after[..3].parse::<u16>().unwrap_or(0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DetectVerdict {
    Yes,
    No,
    NeedMore,
}

fn could_be_http_request(buf: &[u8]) -> DetectVerdict {
    let sample = &buf[..buf.len().min(8)];
    let mut partial = false;
    for &prefix in HTTP_METHODS {
        if sample.starts_with(prefix) {
            return DetectVerdict::Yes;
        }
        if prefix.starts_with(sample) {
            partial = true;
        }
    }
    if partial {
        DetectVerdict::NeedMore
    } else {
        DetectVerdict::No
    }
}

fn could_be_http_response(buf: &[u8]) -> DetectVerdict {
    let sample = &buf[..buf.len().min(RESPONSE_PREFIX.len())];
    if sample.starts_with(RESPONSE_PREFIX) {
        DetectVerdict::Yes
    } else if RESPONSE_PREFIX.starts_with(sample) {
        DetectVerdict::NeedMore
    } else {
        DetectVerdict::No
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[derive(Clone, Copy)]
enum StreamMode {
    Detect,
    Headers,
    Fixed(usize),
    ChunkSize,
    ChunkData(usize),
    ChunkTrailers,
    Passthrough,
}

struct DirectionalRewriter {
    mode: StreamMode,
    buffer: Vec<u8>,
}

impl DirectionalRewriter {
    fn new() -> Self {
        Self {
            mode: StreamMode::Detect,
            buffer: Vec::new(),
        }
    }

    fn push<D, H>(&mut self, chunk: &[u8], detect: D, mut on_head: H) -> Vec<Vec<u8>>
    where
        D: Fn(&[u8]) -> DetectVerdict,
        H: FnMut(&[u8]) -> (Vec<u8>, StreamMode),
    {
        if chunk.is_empty() {
            return Vec::new();
        }
        if matches!(self.mode, StreamMode::Passthrough) {
            return vec![chunk.to_vec()];
        }
        self.buffer.extend_from_slice(chunk);
        let mut out = Vec::new();

        while !self.buffer.is_empty() {
            match self.mode {
                StreamMode::Passthrough => {
                    out.push(std::mem::take(&mut self.buffer));
                    break;
                }
                StreamMode::Detect => match detect(&self.buffer) {
                    DetectVerdict::NeedMore => break,
                    DetectVerdict::No => self.mode = StreamMode::Passthrough,
                    DetectVerdict::Yes => self.mode = StreamMode::Headers,
                },
                StreamMode::Headers => {
                    let Some(end) = find_subslice(&self.buffer, b"\r\n\r\n") else {
                        if self.buffer.len() > MAX_HTTP_HEADER_BYTES {
                            self.mode = StreamMode::Passthrough;
                            continue;
                        }
                        break;
                    };
                    let raw_head = self.buffer[..end].to_vec();
                    self.buffer.drain(..end + 4);
                    let (head, next) = on_head(&raw_head);
                    out.push(head);
                    self.mode = next;
                }
                StreamMode::Fixed(remaining) => {
                    let take = remaining.min(self.buffer.len());
                    let piece: Vec<u8> = self.buffer.drain(..take).collect();
                    out.push(piece);
                    let left = remaining - take;
                    self.mode = if left == 0 {
                        StreamMode::Detect
                    } else {
                        StreamMode::Fixed(left)
                    };
                }
                StreamMode::ChunkSize => {
                    let Some(line_end) = find_subslice(&self.buffer, b"\r\n") else {
                        if self.buffer.len() > MAX_CHUNK_LINE_BYTES {
                            self.mode = StreamMode::Passthrough;
                            continue;
                        }
                        break;
                    };
                    let line_text = latin1_to_string(&self.buffer[..line_end]);
                    let hex = line_text.split(';').next().unwrap_or("").trim();
                    if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        self.mode = StreamMode::Passthrough;
                        continue;
                    }
                    let Ok(size) = usize::from_str_radix(hex, 16) else {
                        self.mode = StreamMode::Passthrough;
                        continue;
                    };
                    let header_bytes: Vec<u8> = self.buffer.drain(..line_end + 2).collect();
                    out.push(header_bytes);
                    if size == 0 {
                        self.mode = StreamMode::ChunkTrailers;
                    } else {
                        match size.checked_add(2) {
                            Some(total) => self.mode = StreamMode::ChunkData(total),
                            None => self.mode = StreamMode::Passthrough,
                        }
                    }
                }
                StreamMode::ChunkData(remaining) => {
                    let take = remaining.min(self.buffer.len());
                    let piece: Vec<u8> = self.buffer.drain(..take).collect();
                    out.push(piece);
                    let left = remaining - take;
                    self.mode = if left == 0 {
                        StreamMode::ChunkSize
                    } else {
                        StreamMode::ChunkData(left)
                    };
                }
                StreamMode::ChunkTrailers => {
                    let Some(line_end) = find_subslice(&self.buffer, b"\r\n") else {
                        if self.buffer.len() > MAX_HTTP_HEADER_BYTES {
                            self.mode = StreamMode::Passthrough;
                            continue;
                        }
                        break;
                    };
                    let line_bytes: Vec<u8> = self.buffer.drain(..line_end + 2).collect();
                    out.push(line_bytes);
                    if line_end == 0 {
                        self.mode = StreamMode::Detect;
                    }
                }
            }
        }
        out
    }

    fn flush(&mut self) -> Vec<Vec<u8>> {
        if self.buffer.is_empty() {
            return Vec::new();
        }
        self.mode = StreamMode::Passthrough;
        vec![std::mem::take(&mut self.buffer)]
    }
}

/// Bidirectional HTTP/1.x header rewriter for a single forwarded TCP connection.
pub struct HttpForwardRewriter {
    local_port: u16,
    remote_port: u16,
    mappings: Arc<dyn Fn() -> Vec<ForwardPortMapping> + Send + Sync>,
    head_requests: VecDeque<bool>,
    requests: DirectionalRewriter,
    responses: DirectionalRewriter,
}

impl HttpForwardRewriter {
    pub fn new(
        local_port: u16,
        remote_port: u16,
        mappings: Arc<dyn Fn() -> Vec<ForwardPortMapping> + Send + Sync>,
    ) -> Self {
        Self {
            local_port,
            remote_port,
            mappings,
            head_requests: VecDeque::new(),
            requests: DirectionalRewriter::new(),
            responses: DirectionalRewriter::new(),
        }
    }

    pub fn client_to_host(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        let local_port = self.local_port;
        let remote_port = self.remote_port;
        let mappings = &self.mappings;
        let head_requests = &mut self.head_requests;
        self.requests.push(data, could_be_http_request, |raw_head| {
            let current = mappings();
            let parsed = rewrite_request_headers(raw_head, local_port, remote_port, &current);
            head_requests.push_back(parsed.method == "HEAD");
            let next = if parsed.upgrade || parsed.has_unknown_transfer_encoding {
                StreamMode::Passthrough
            } else if parsed.chunked {
                StreamMode::ChunkSize
            } else if let Some(len) = parsed.content_length
                && len > 0
            {
                StreamMode::Fixed(len)
            } else {
                StreamMode::Detect
            };
            (parsed.head, next)
        })
    }

    pub fn flush_client_to_host(&mut self) -> Vec<Vec<u8>> {
        self.requests.flush()
    }

    pub fn host_to_client(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        let mappings = &self.mappings;
        let head_requests = &mut self.head_requests;
        self.responses
            .push(data, could_be_http_response, |raw_head| {
                let current = mappings();
                let parsed = rewrite_response_headers(raw_head, &current);
                let next = if parsed.status == 101 {
                    head_requests.pop_front();
                    StreamMode::Passthrough
                } else if (100..200).contains(&parsed.status) {
                    StreamMode::Detect
                } else {
                    let is_head = head_requests.pop_front() == Some(true);
                    if is_head || parsed.status == 204 || parsed.status == 304 {
                        StreamMode::Detect
                    } else if parsed.has_unknown_transfer_encoding {
                        StreamMode::Passthrough
                    } else if parsed.chunked {
                        StreamMode::ChunkSize
                    } else if let Some(len) = parsed.content_length {
                        if len > 0 {
                            StreamMode::Fixed(len)
                        } else {
                            StreamMode::Detect
                        }
                    } else {
                        StreamMode::Passthrough
                    }
                };
                (parsed.head, next)
            })
    }

    pub fn flush_host_to_client(&mut self) -> Vec<Vec<u8>> {
        self.responses.flush()
    }
}
