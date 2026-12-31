use std::collections::HashMap;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Deserializer, Serialize};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};
use tokio::sync::watch;

pub const MAX_CONTROL_LINE_BYTES: usize = 4 * 1024 * 1024;

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_headers_null_default<'de, D>(
    deserializer: D,
) -> Result<HashMap<String, String>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<HashMap<String, Option<String>>>::deserialize(deserializer)?;
    Ok(opt
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| (k, v.unwrap_or_default()))
        .collect())
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeInMessage {
    #[serde(
        rename = "type",
        default,
        deserialize_with = "deserialize_null_default"
    )]
    pub msg_type: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub token: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub upstream_url: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub agent_protocol: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub upstream_protocol: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub auth_kind: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub api_key: String,
    #[serde(default, deserialize_with = "deserialize_headers_null_default")]
    pub headers: HashMap<String, String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub proxy_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeOutMessage {
    #[serde(rename = "type")]
    pub msg_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl BridgeOutMessage {
    pub fn ready(host: String, port: u16, version: String) -> Self {
        Self {
            msg_type: "ready".to_owned(),
            host: Some(host),
            port: Some(port),
            version: if version.is_empty() {
                None
            } else {
                Some(version)
            },
            token: None,
            status: None,
            stage: None,
            detail: None,
            error: None,
            message: None,
        }
    }

    pub fn port_in_use(port: u16, error: String) -> Self {
        Self {
            msg_type: "port_in_use".to_owned(),
            host: None,
            port: Some(port),
            version: None,
            token: None,
            status: None,
            stage: None,
            detail: None,
            error: Some(error),
            message: None,
        }
    }

    pub fn conversion_error(token: String, status: u16, stage: String, detail: String) -> Self {
        Self {
            msg_type: "conversion_error".to_owned(),
            host: None,
            port: None,
            version: None,
            token: Some(token),
            status: Some(status),
            stage: Some(stage),
            detail: Some(detail),
            error: None,
            message: None,
        }
    }

    pub fn error(message: String) -> Self {
        Self {
            msg_type: "error".to_owned(),
            host: None,
            port: None,
            version: None,
            token: None,
            status: None,
            stage: None,
            detail: None,
            error: None,
            message: Some(message),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Lease {
    pub token: String,
    pub upstream_url: String,
    pub agent_protocol: String,
    pub upstream_protocol: String,
    pub auth_kind: String,
    pub api_key: String,
    pub headers: HashMap<String, String>,
    pub proxy_url: String,
}

#[derive(Default)]
struct LeaseStoreInner {
    leases: HashMap<String, Arc<Lease>>,
    default_proxy: String,
}

#[derive(Default)]
pub struct LeaseStore {
    inner: RwLock<LeaseStoreInner>,
}

impl LeaseStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, lease: Lease) {
        if lease.token.is_empty() {
            return;
        }
        let mut copied_headers = HashMap::with_capacity(lease.headers.len());
        for (k, v) in lease.headers {
            let key = k.trim();
            if !key.is_empty() {
                copied_headers.insert(key.to_owned(), v);
            }
        }
        let entry = Arc::new(Lease {
            token: lease.token,
            upstream_url: lease.upstream_url.trim().trim_end_matches('/').to_owned(),
            agent_protocol: lease.agent_protocol.trim().to_owned(),
            upstream_protocol: lease.upstream_protocol.trim().to_owned(),
            auth_kind: normalize_auth_kind(&lease.auth_kind).to_owned(),
            api_key: lease.api_key,
            headers: copied_headers,
            proxy_url: lease.proxy_url.trim().to_owned(),
        });
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.leases.insert(entry.token.clone(), entry);
    }

    pub fn delete(&self, token: &str) {
        if token.is_empty() {
            return;
        }
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.leases.remove(token);
    }

    pub fn get(&self, token: &str) -> Option<Arc<Lease>> {
        if token.is_empty() {
            return None;
        }
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard.leases.get(token).cloned()
    }

    pub fn set_default_proxy(&self, proxy_url: &str) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.default_proxy = proxy_url.trim().to_owned();
    }

    pub fn effective_proxy(&self, lease: Option<&Lease>) -> String {
        if let Some(l) = lease
            && !l.proxy_url.is_empty()
        {
            return l.proxy_url.clone();
        }
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard.default_proxy.clone()
    }
}

pub fn normalize_auth_kind(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "bearer" => "bearer",
        "x-api-key" => "x-api-key",
        "none" => "none",
        _ => "bearer",
    }
}

type WriteErrorHandler = Arc<dyn Fn(&io::Error) + Send + Sync>;

pub struct ControlWriter {
    out: Mutex<Box<dyn Write + Send>>,
    on_error: Option<WriteErrorHandler>,
}

impl ControlWriter {
    pub fn new<W: Write + Send + 'static>(writer: W) -> Self {
        Self {
            out: Mutex::new(Box::new(writer)),
            on_error: None,
        }
    }

    pub fn with_write_error_handler<W, F>(writer: W, on_error: F) -> Self
    where
        W: Write + Send + 'static,
        F: Fn(&io::Error) + Send + Sync + 'static,
    {
        Self {
            out: Mutex::new(Box::new(writer)),
            on_error: Some(Arc::new(on_error)),
        }
    }

    pub fn send(&self, msg: &BridgeOutMessage) -> io::Result<()> {
        let mut data = serde_json::to_vec(msg).map_err(io::Error::other)?;
        data.push(b'\n');
        let res = {
            let mut guard = self.out.lock().unwrap_or_else(|e| e.into_inner());
            guard.write_all(&data).and_then(|()| guard.flush())
        };
        if let Err(ref err) = res
            && let Some(ref on_error) = self.on_error
        {
            on_error(err);
        }
        res
    }
}

/// Processes a single JSONL control line. Returns `true` if a `shutdown` command was received.
pub fn handle_control_line(line: &str, store: &LeaseStore, writer: Option<&ControlWriter>) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let msg: BridgeInMessage = match serde_json::from_str::<Option<BridgeInMessage>>(trimmed) {
        Ok(Some(m)) => m,
        Ok(None) => return false,
        Err(_) => {
            if let Some(w) = writer {
                let _ = w.send(&BridgeOutMessage::error(
                    "invalid control message".to_owned(),
                ));
            }
            return false;
        }
    };
    match msg.msg_type.as_str() {
        "lease_set" => {
            store.set(Lease {
                token: msg.token,
                upstream_url: msg.upstream_url,
                agent_protocol: msg.agent_protocol,
                upstream_protocol: msg.upstream_protocol,
                auth_kind: msg.auth_kind,
                api_key: msg.api_key,
                headers: msg.headers,
                proxy_url: msg.proxy_url,
            });
            false
        }
        "lease_delete" => {
            store.delete(&msg.token);
            false
        }
        "proxy_set" => {
            store.set_default_proxy(&msg.proxy_url);
            false
        }
        "shutdown" => true,
        _ => false,
    }
}

/// Runs the JSONL control loop asynchronously until EOF, `shutdown`, line-size overflow, or
/// cancellation via `shutdown_rx`.
pub async fn run_control_loop<R, F>(
    mut reader: R,
    store: Arc<LeaseStore>,
    writer: Option<Arc<ControlWriter>>,
    mut shutdown_rx: watch::Receiver<bool>,
    on_shutdown: F,
) where
    R: AsyncBufRead + Unpin,
    F: FnOnce(),
{
    let mut buf = Vec::with_capacity(4096);
    loop {
        if *shutdown_rx.borrow_and_update() {
            return;
        }
        buf.clear();
        let read_res = tokio::select! {
            biased;
            res = shutdown_rx.changed() => {
                if res.is_err() || *shutdown_rx.borrow_and_update() {
                    return;
                }
                continue;
            }
            res = read_bounded_line(&mut reader, &mut buf, MAX_CONTROL_LINE_BYTES) => res,
        };
        match read_res {
            Ok(ReadLineStatus::Eof) => break,
            Ok(ReadLineStatus::Line) => {
                let line = String::from_utf8_lossy(&buf);
                if handle_control_line(&line, &store, writer.as_deref()) {
                    on_shutdown();
                    return;
                }
            }
            Ok(ReadLineStatus::TooLong) => {
                if let Some(w) = writer.as_deref() {
                    let _ = w.send(&BridgeOutMessage::error(
                        "invalid control message".to_owned(),
                    ));
                }
                break;
            }
            Err(_) => break,
        }
    }
}

/// Synchronous helper primarily used in tests to replay a control script string.
pub fn run_control_script(input: &str, store: &LeaseStore, writer: Option<&ControlWriter>) -> bool {
    for line in input.lines() {
        if handle_control_line(line, store, writer) {
            return true;
        }
    }
    false
}

enum ReadLineStatus {
    Line,
    Eof,
    TooLong,
}

async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
    limit: usize,
) -> io::Result<ReadLineStatus> {
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(if out.is_empty() {
                ReadLineStatus::Eof
            } else {
                ReadLineStatus::Line
            });
        }
        if let Some(nl) = available.iter().position(|&b| b == b'\n') {
            if out.len() + nl > limit {
                reader.consume(nl + 1);
                return Ok(ReadLineStatus::TooLong);
            }
            out.extend_from_slice(&available[..nl]);
            reader.consume(nl + 1);
            return Ok(ReadLineStatus::Line);
        }
        if out.len() + available.len() > limit {
            let len = available.len();
            reader.consume(len);
            return Ok(ReadLineStatus::TooLong);
        }
        out.extend_from_slice(available);
        let len = available.len();
        reader.consume(len);
    }
}
