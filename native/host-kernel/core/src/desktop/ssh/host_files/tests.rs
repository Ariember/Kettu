use super::*;

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

use crate::desktop::ssh::channel::{
    ChannelError as SubprocessChannelError, ChannelTarget, ConnectMode, ConnectRequest,
    ConnectionInfo, ExitSummary, LoopbackTarget, RecvEvent, SshTarget, TransportKind,
};
use crate::desktop::ssh::hub::{
    ByteChannelDriver, HubEvent, HubIdentity, HubState, ReconnectPolicy, SshHostHub,
    SshHostHubConfig, derive_host_id,
};
use crate::transport::channel::{
    ChannelConfig as NoiseChannelConfig, ChannelMessage, DEFAULT_MAX_BUFFERED_BYTES, FramedChannel,
    HandshakeResponder, ResponderConfig, StaticKeypair,
};
use crate::transport::framer::{StreamFramer, encode_stream_frame};
use crate::transport::session::{ClosingReason, DATA_LANE_FEATURE, SessionConfig};
use crate::transport::streams::{
    PullArchiveAck, PullFileAck, PushFileAck, PushFileDone, encode_ndjson_frame,
};
use crate::transport::transfer::sha256_hex;

struct MemoryPipe {
    c2s: Mutex<PipeBuf>,
    c2s_cv: Condvar,
    s2c: Mutex<PipeBuf>,
    s2c_cv: Condvar,
}

struct PipeBuf {
    bytes: VecDeque<u8>,
    closed: bool,
}

impl MemoryPipe {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            c2s: Mutex::new(PipeBuf {
                bytes: VecDeque::new(),
                closed: false,
            }),
            c2s_cv: Condvar::new(),
            s2c: Mutex::new(PipeBuf {
                bytes: VecDeque::new(),
                closed: false,
            }),
            s2c_cv: Condvar::new(),
        })
    }

    fn client_send(&self, data: &[u8]) -> Result<(), SubprocessChannelError> {
        let mut guard = self.c2s.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return Err(SubprocessChannelError::BrokenPipe);
        }
        guard.bytes.extend(data);
        self.c2s_cv.notify_all();
        Ok(())
    }

    fn client_recv(&self, timeout: Duration) -> Result<RecvEvent, SubprocessChannelError> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.s2c.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if !guard.bytes.is_empty() {
                let out: Vec<u8> = guard.bytes.drain(..).collect();
                return Ok(RecvEvent::Data(out));
            }
            if guard.closed {
                return Ok(RecvEvent::Eof(ExitSummary {
                    code: Some(0),
                    problem: None,
                    detail: String::new(),
                }));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(RecvEvent::Timeout);
            }
            let (next, _) = self
                .s2c_cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next;
        }
    }

    fn server_send(&self, data: &[u8]) -> bool {
        let mut guard = self.s2c.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return false;
        }
        guard.bytes.extend(data);
        self.s2c_cv.notify_all();
        true
    }

    fn server_recv(&self, timeout: Duration) -> Option<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.c2s.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if !guard.bytes.is_empty() {
                return Some(guard.bytes.drain(..).collect());
            }
            if guard.closed {
                return None;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Some(Vec::new());
            }
            let (next, _) = self
                .c2s_cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next;
        }
    }

    fn close_both(&self) {
        {
            let mut guard = self.c2s.lock().unwrap_or_else(PoisonError::into_inner);
            guard.closed = true;
            self.c2s_cv.notify_all();
        }
        {
            let mut guard = self.s2c.lock().unwrap_or_else(PoisonError::into_inner);
            guard.closed = true;
            self.s2c_cv.notify_all();
        }
    }
}

type ServerHandler = Arc<dyn Fn(u64, ConnectRequest, Arc<MemoryPipe>) + Send + Sync + 'static>;

struct MockDriverState {
    next_gen: u64,
    active_gen: u64,
    pipes: HashMap<u64, Arc<MemoryPipe>>,
    handles: Vec<JoinHandle<()>>,
}

struct MockByteDriver {
    state: Mutex<MockDriverState>,
    starts: AtomicUsize,
    handler: ServerHandler,
}

impl MockByteDriver {
    fn new<F>(handler: F) -> Arc<Self>
    where
        F: Fn(u64, ConnectRequest, Arc<MemoryPipe>) + Send + Sync + 'static,
    {
        Arc::new(Self {
            state: Mutex::new(MockDriverState {
                next_gen: 0,
                active_gen: 0,
                pipes: HashMap::new(),
                handles: Vec::new(),
            }),
            starts: AtomicUsize::new(0),
            handler: Arc::new(handler),
        })
    }

    fn join_all(&self) {
        let handles: Vec<JoinHandle<()>> = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            for pipe in state.pipes.values() {
                pipe.close_both();
            }
            std::mem::take(&mut state.handles)
        };
        for h in handles {
            let _ = h.join();
        }
    }
}

impl Drop for MockByteDriver {
    fn drop(&mut self) {
        self.join_all();
    }
}

impl ByteChannelDriver for MockByteDriver {
    fn start(&self, request: ConnectRequest) -> Result<ConnectionInfo, SubprocessChannelError> {
        self.starts.fetch_add(1, Ordering::AcqRel);
        let transport = match request.target {
            ChannelTarget::Ssh(_) => TransportKind::Ssh,
            ChannelTarget::Wsl(_) => TransportKind::Wsl,
        };
        let loopback = match &request.mode {
            ConnectMode::Direct { target } => *target,
            ConnectMode::Bootstrap { .. } => LoopbackTarget::ipv4(22999)?,
        };
        let pipe = MemoryPipe::new();
        let generation = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.next_gen += 1;
            let g = state.next_gen;
            state.active_gen = g;
            state.pipes.insert(g, Arc::clone(&pipe));
            g
        };
        let handler = Arc::clone(&self.handler);
        let pipe_srv = Arc::clone(&pipe);
        let handle = thread::spawn(move || handler(generation, request, pipe_srv));
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.handles.push(handle);
        }
        Ok(ConnectionInfo {
            generation,
            transport,
            pid: 5000 + generation as u32,
            loopback,
            bootstrap: None,
        })
    }

    fn send(&self, generation: u64, bytes: &[u8]) -> Result<(), SubprocessChannelError> {
        let pipe = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.active_gen != generation {
                return Err(SubprocessChannelError::StaleGeneration {
                    active: state.active_gen,
                    requested: generation,
                });
            }
            state.pipes.get(&generation).cloned()
        };
        pipe.ok_or(SubprocessChannelError::Closed)?
            .client_send(bytes)
    }

    fn send_with_timeout(
        &self,
        generation: u64,
        bytes: &[u8],
        _timeout: Duration,
    ) -> Result<(), SubprocessChannelError> {
        self.send(generation, bytes)
    }

    fn recv(
        &self,
        generation: u64,
        timeout: Duration,
    ) -> Result<RecvEvent, SubprocessChannelError> {
        let pipe = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.active_gen != generation {
                return Err(SubprocessChannelError::StaleGeneration {
                    active: state.active_gen,
                    requested: generation,
                });
            }
            state.pipes.get(&generation).cloned()
        };
        pipe.ok_or(SubprocessChannelError::Closed)?
            .client_recv(timeout)
    }

    fn cancel_current(&self) {}

    fn close(&self, generation: u64) -> Result<Option<ExitSummary>, SubprocessChannelError> {
        let pipe = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.pipes.remove(&generation)
        };
        if let Some(p) = pipe {
            p.close_both();
            Ok(Some(ExitSummary {
                code: Some(0),
                problem: None,
                detail: String::new(),
            }))
        } else {
            Ok(None)
        }
    }

    fn close_current(&self) -> Option<ExitSummary> {
        let pipe = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let cur = state.active_gen;
            state.pipes.remove(&cur)
        };
        pipe.map(|p| {
            p.close_both();
            ExitSummary {
                code: Some(0),
                problem: None,
                detail: String::new(),
            }
        })
    }
}

fn server_accept_noise(
    pipe: &MemoryPipe,
    host_key: &StaticKeypair,
    expected_client_key: &[u8; 32],
) -> Option<FramedChannel> {
    let mut framer = StreamFramer::new(DEFAULT_MAX_BUFFERED_BYTES).ok()?;
    let mut msg1 = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let chunk = pipe.server_recv(Duration::from_millis(25))?;
        if chunk.is_empty() {
            continue;
        }
        let frames = framer.push(&chunk).ok()?;
        if !frames.is_empty() {
            msg1 = Some(frames[0].clone());
            break;
        }
    }
    let msg1 = msg1?;
    let mut responder = HandshakeResponder::new(ResponderConfig::paired(host_key)).ok()?;
    responder
        .read_message_1(&msg1, |k| k == expected_client_key)
        .ok()?;
    let (msg2, session) = responder.write_message_2(&[]).ok()?;
    let framed_msg2 = encode_stream_frame(&msg2).ok()?;
    if !pipe.server_send(&framed_msg2) {
        return None;
    }
    FramedChannel::new(session, NoiseChannelConfig::default()).ok()
}

fn server_send_json(pipe: &MemoryPipe, ch: &mut FramedChannel, val: &Value) -> bool {
    let Ok(wire) = ch.send_framed_bytes(&ChannelMessage::Json(val.clone())) else {
        return false;
    };
    pipe.server_send(&wire)
}

fn server_send_bytes(pipe: &MemoryPipe, ch: &mut FramedChannel, stream: u32, data: &[u8]) -> bool {
    let Ok(wire) = ch.send_framed_bytes(&ChannelMessage::Bytes {
        stream,
        data: data.to_vec(),
    }) else {
        return false;
    };
    pipe.server_send(&wire)
}

fn server_recv_messages(
    pipe: &MemoryPipe,
    ch: &mut FramedChannel,
    timeout: Duration,
) -> Option<Vec<ChannelMessage>> {
    let deadline = Instant::now() + timeout;
    let mut msgs = Vec::new();
    while Instant::now() < deadline {
        let chunk = pipe.server_recv(Duration::from_millis(20))?;
        if chunk.is_empty() {
            continue;
        }
        if ch.feed(&chunk, |m| msgs.push(m), |_| {}).is_err() {
            return None;
        }
        if !msgs.is_empty() {
            return Some(msgs);
        }
    }
    Some(Vec::new())
}

#[derive(Clone)]
struct FakeNode {
    kind: &'static str,
    bytes: Vec<u8>,
    mtime_ms: f64,
    readable: bool,
    writable: bool,
    editable: bool,
    binary: bool,
}

impl FakeNode {
    fn dir() -> Self {
        Self {
            kind: "dir",
            bytes: Vec::new(),
            mtime_ms: 1_700_000_000_000.0,
            readable: true,
            writable: true,
            editable: false,
            binary: false,
        }
    }

    fn text(body: &str) -> Self {
        Self {
            kind: "file",
            bytes: body.as_bytes().to_vec(),
            mtime_ms: 1_700_000_001_000.0,
            readable: true,
            writable: true,
            editable: true,
            binary: false,
        }
    }

    fn binary(bytes: Vec<u8>) -> Self {
        Self {
            kind: "file",
            bytes,
            mtime_ms: 1_700_000_002_000.0,
            readable: true,
            writable: true,
            editable: false,
            binary: true,
        }
    }

    fn symlink() -> Self {
        Self {
            kind: "symlink",
            bytes: Vec::new(),
            mtime_ms: 1_700_000_003_000.0,
            readable: true,
            writable: true,
            editable: false,
            binary: false,
        }
    }
}

struct FakeRemoteFs {
    sep: char,
    home: String,
    roots: Vec<(String, String, &'static str)>,
    nodes: HashMap<String, FakeNode>,
    rpc_calls: Vec<(String, Value)>,
    data_streams: Vec<Value>,
    uploads: HashMap<String, Vec<u8>>,
    inject_malicious_list: bool,
}

impl FakeRemoteFs {
    fn posix() -> Self {
        let home = "/home/dev".to_owned();
        let folder = "/home/dev/Folder".to_owned();
        let mut nodes = HashMap::new();
        nodes.insert("/".to_owned(), FakeNode::dir());
        nodes.insert("/home".to_owned(), FakeNode::dir());
        nodes.insert(home.clone(), FakeNode::dir());
        nodes.insert(folder.clone(), FakeNode::dir());
        nodes.insert("/home/dev/note.txt".to_owned(), FakeNode::text("before"));
        nodes.insert(
            "/home/dev/settings.txt".to_owned(),
            FakeNode::text("password=never-forward-this-synthetic-value"),
        );
        nodes.insert("/home/dev/.env".to_owned(), FakeNode::text("private"));
        nodes.insert("/home/dev/link.txt".to_owned(), FakeNode::symlink());
        nodes.insert(
            "/home/dev/Folder/sample.bin".to_owned(),
            FakeNode::binary(vec![0, 1, 2, 3]),
        );
        nodes.insert(
            "/home/dev/Folder/huge.txt".to_owned(),
            FakeNode::binary(vec![b'x'; FILE_READ_LIMIT as usize + 1]),
        );
        Self {
            sep: '/',
            home: home.clone(),
            roots: vec![
                ("Home".to_owned(), home, "home"),
                ("Folder".to_owned(), folder, "documents"),
                ("/".to_owned(), "/".to_owned(), "root"),
            ],
            nodes,
            rpc_calls: Vec::new(),
            data_streams: Vec::new(),
            uploads: HashMap::new(),
            inject_malicious_list: false,
        }
    }

    fn windows() -> Self {
        let home = "C:\\Users\\dev".to_owned();
        let folder = "C:\\Users\\dev\\Docs".to_owned();
        let mut nodes = HashMap::new();
        nodes.insert("C:\\".to_owned(), FakeNode::dir());
        nodes.insert("C:\\Users".to_owned(), FakeNode::dir());
        nodes.insert(home.clone(), FakeNode::dir());
        nodes.insert(folder.clone(), FakeNode::dir());
        nodes.insert(
            "C:\\Users\\dev\\readme.txt".to_owned(),
            FakeNode::text("win-body"),
        );
        Self {
            sep: '\\',
            home: home.clone(),
            roots: vec![
                ("Home".to_owned(), home, "home"),
                ("C:".to_owned(), "C:\\".to_owned(), "drive"),
            ],
            nodes,
            rpc_calls: Vec::new(),
            data_streams: Vec::new(),
            uploads: HashMap::new(),
            inject_malicious_list: false,
        }
    }

    fn basename<'a>(&self, path: &'a str) -> &'a str {
        path.rsplit(self.sep)
            .find(|s| !s.is_empty())
            .unwrap_or(path)
    }

    fn parent(&self, path: &str) -> Option<String> {
        let p = remote_dirname(self.sep, path);
        (p != path).then(|| p.to_owned())
    }

    fn entry_json(&self, path: &str, node: &FakeNode) -> Value {
        let name = self.basename(path);
        json!({
            "name": name,
            "path": path,
            "kind": node.kind,
            "size": node.bytes.len() as u64,
            "mtimeMs": node.mtime_ms,
            "hidden": name.starts_with('.'),
            "readable": node.readable,
            "writable": node.writable,
        })
    }

    fn handle_rpc(
        &mut self,
        method: &str,
        params: &Value,
    ) -> Result<Value, (&'static str, &'static str)> {
        self.rpc_calls.push((method.to_owned(), params.clone()));
        match method {
            "fs.roots" => {
                let roots: Vec<Value> = self
                    .roots
                    .iter()
                    .map(
                        |(label, path, kind)| json!({ "label": label, "path": path, "kind": kind }),
                    )
                    .collect();
                Ok(json!({
                    "sep": self.sep.to_string(),
                    "home": self.home,
                    "roots": roots,
                }))
            }
            "fs.stat" => {
                let path = params
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or(("invalid_params", "missing path"))?;
                let node = self.nodes.get(path).ok_or(("not_found", "missing"))?;
                Ok(self.entry_json(path, node))
            }
            "fs.listDir" => {
                let folder = params
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or(("invalid_params", "missing path"))?;
                let include_hidden = params
                    .get("includeHidden")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let node = self.nodes.get(folder).ok_or(("not_found", "missing"))?;
                if node.kind != "dir" {
                    return Err(("invalid_params", "not a dir"));
                }
                let mut entries: Vec<Value> = self
                    .nodes
                    .iter()
                    .filter(|(p, _)| p.as_str() != folder && remote_dirname(self.sep, p) == folder)
                    .filter(|(p, _)| include_hidden || !self.basename(p).starts_with('.'))
                    .map(|(p, n)| self.entry_json(p, n))
                    .collect();
                entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
                if self.inject_malicious_list {
                    entries.push(json!({
                        "name": "../fake.txt",
                        "path": "/home/fake.txt",
                        "kind": "file",
                        "size": 4,
                        "mtimeMs": 1_700_000_001_000.0,
                        "hidden": false,
                        "readable": true,
                        "writable": true,
                    }));
                    entries.push(json!({
                        "name": "disguised.txt",
                        "path": "/home/private.txt",
                        "kind": "file",
                        "size": 4,
                        "mtimeMs": 1_700_000_001_000.0,
                        "hidden": false,
                        "readable": true,
                        "writable": true,
                    }));
                }
                Ok(json!({
                    "path": folder,
                    "parent": self.parent(folder),
                    "entries": entries,
                    "truncated": false,
                }))
            }
            "fs.read" => {
                let path = params
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or(("invalid_params", "missing path"))?;
                let node = self.nodes.get(path).ok_or(("not_found", "missing"))?;
                if node.kind != "file" {
                    return Err(("invalid_params", "not a file"));
                }
                if node.binary {
                    return Ok(json!({
                        "kind": "binary",
                        "path": path,
                        "size": node.bytes.len() as u64,
                    }));
                }
                let text =
                    String::from_utf8(node.bytes.clone()).map_err(|_| ("internal", "non-utf8"))?;
                Ok(json!({
                    "kind": "text",
                    "path": path,
                    "size": node.bytes.len() as u64,
                    "text": text,
                    "editable": node.editable,
                    "version": sha256_hex(&node.bytes),
                }))
            }
            "fs.write" => {
                let path = params
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or(("invalid_params", "missing path"))?;
                let text = params
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or(("invalid_params", "missing text"))?;
                let expected = params.get("version").and_then(Value::as_str);
                let node = self.nodes.get_mut(path).ok_or(("not_found", "missing"))?;
                if let Some(exp) = expected
                    && sha256_hex(&node.bytes) != exp
                {
                    return Err(("conflict", "version mismatch"));
                }
                node.bytes = text.as_bytes().to_vec();
                node.mtime_ms += 10.0;
                Ok(json!({
                    "version": sha256_hex(&node.bytes),
                    "size": node.bytes.len() as u64,
                }))
            }
            "fs.mkdir" => {
                let path = params
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or(("invalid_params", "missing path"))?;
                if self.nodes.contains_key(path) {
                    return Err(("conflict", "exists"));
                }
                self.nodes.insert(path.to_owned(), FakeNode::dir());
                Ok(Value::Null)
            }
            "fs.rename" => {
                let from = params
                    .get("from")
                    .and_then(Value::as_str)
                    .ok_or(("invalid_params", "missing from"))?;
                let to = params
                    .get("to")
                    .and_then(Value::as_str)
                    .ok_or(("invalid_params", "missing to"))?;
                if self.nodes.contains_key(to) {
                    return Err(("conflict", "target exists"));
                }
                let node = self.nodes.remove(from).ok_or(("not_found", "missing"))?;
                self.nodes.insert(to.to_owned(), node);
                Ok(Value::Null)
            }
            "fs.delete" => {
                if params.get("permanently").is_some() {
                    return Err(("invalid_params", "unexpected permanently"));
                }
                let paths = params
                    .get("paths")
                    .and_then(Value::as_array)
                    .ok_or(("invalid_params", "missing paths"))?;
                for item in paths {
                    let p = item.as_str().ok_or(("invalid_params", "invalid path"))?;
                    self.nodes.remove(p).ok_or(("not_found", "missing"))?;
                }
                Ok(Value::Null)
            }
            _ => Err(("unknown_method", "unsupported method")),
        }
    }
}

struct TestHarness {
    hub: Arc<SshHostHub>,
    host_id: String,
    generation: u64,
    fs: Arc<Mutex<FakeRemoteFs>>,
    staging_dir: TempDir,
}

impl TestHarness {
    fn new(seed: u8, fs_state: FakeRemoteFs, supports_data_lane: bool) -> Self {
        let client_id = HubIdentity::from_private_bytes([seed; 32]).expect("valid client identity");
        let host_kp =
            Arc::new(StaticKeypair::from_private([seed.wrapping_add(0x41); 32]).expect("host key"));
        let host_pub = *host_kp.public_key();
        let host_id = derive_host_id(&host_pub);
        let client_pub = *client_id.public_key();
        let client_dev_id = client_id.device_id().to_owned();
        let fs_arc = Arc::new(Mutex::new(fs_state));

        let features = if supports_data_lane {
            json!([DATA_LANE_FEATURE, "response-stream", "bytes"])
        } else {
            json!(["response-stream", "bytes"])
        };

        let host_kp_ctrl = Arc::clone(&host_kp);
        let host_id_ctrl = host_id.clone();
        let dev_id_ctrl = client_dev_id.clone();
        let fs_ctrl = Arc::clone(&fs_arc);
        let features_ctrl = features.clone();
        let control = MockByteDriver::new(move |_, _, pipe| {
            let Some(mut ch) = server_accept_noise(&pipe, &host_kp_ctrl, &client_pub) else {
                return;
            };
            let Some(_) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(2)) else {
                return;
            };
            let welcome = json!({
                "type": "welcome",
                "protocol": 4,
                "host": {
                    "name": "DevBox",
                    "platform": "linux",
                    "version": "1.2.3",
                    "deviceId": host_id_ctrl,
                },
                "features": features_ctrl,
                "role": "control",
                "device": { "id": dev_id_ctrl, "name": "Workstation" },
                "terminal": false,
                "addresses": [{ "host": "127.0.0.1", "port": 22999 }],
            });
            if !server_send_json(&pipe, &mut ch, &welcome) {
                return;
            }
            while let Some(batch) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(5)) {
                for msg in batch {
                    let ChannelMessage::Json(val) = msg else {
                        continue;
                    };
                    if val.get("type").and_then(Value::as_str) != Some("request") {
                        continue;
                    }
                    let id = val["id"].as_u64().unwrap();
                    let method = val["method"].as_str().unwrap();
                    let params = val.get("params").cloned().unwrap_or(Value::Null);
                    let reply = match fs_ctrl.lock().unwrap().handle_rpc(method, &params) {
                        Ok(result) => json!({ "type": "response", "id": id, "result": result }),
                        Err((code, message)) => json!({
                            "type": "error",
                            "id": id,
                            "error": { "code": code, "message": message },
                        }),
                    };
                    let _ = server_send_json(&pipe, &mut ch, &reply);
                }
            }
        });

        let host_kp_data = Arc::clone(&host_kp);
        let host_id_data = host_id.clone();
        let dev_id_data = client_dev_id;
        let fs_data = Arc::clone(&fs_arc);
        let data = MockByteDriver::new(move |_, _, pipe| {
            let Some(mut ch) = server_accept_noise(&pipe, &host_kp_data, &client_pub) else {
                return;
            };
            let Some(_) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(2)) else {
                return;
            };
            let welcome = json!({
                "type": "welcome",
                "protocol": 4,
                "host": {
                    "name": "DevBox",
                    "platform": "linux",
                    "version": "1.2.3",
                    "deviceId": host_id_data,
                },
                "features": [DATA_LANE_FEATURE, "response-stream", "bytes"],
                "role": "data",
                "device": { "id": dev_id_data, "name": "Workstation" },
                "terminal": false,
                "addresses": [{ "host": "127.0.0.1", "port": 22999 }],
            });
            if !server_send_json(&pipe, &mut ch, &welcome) {
                return;
            }

            let mut upload_streams: HashMap<u32, (String, Option<String>, Vec<u8>)> =
                HashMap::new();
            while let Some(batch) = server_recv_messages(&pipe, &mut ch, Duration::from_secs(5)) {
                for msg in batch {
                    match msg {
                        ChannelMessage::Json(val) => {
                            let kind = val.get("type").and_then(Value::as_str);
                            if kind == Some("lane.open") {
                                let stream = val["stream"].as_u64().unwrap() as u32;
                                let meta = val.get("meta").cloned().unwrap_or(Value::Null);
                                fs_data.lock().unwrap().data_streams.push(meta.clone());
                                let op = meta.get("op").and_then(Value::as_str).unwrap_or("");
                                let _ = server_send_json(
                                    &pipe,
                                    &mut ch,
                                    &json!({
                                        "type": "lane.ack",
                                        "stream": stream,
                                        "ok": true,
                                        "initWindow": 262_144,
                                    }),
                                );
                                match op {
                                    "push-file" => {
                                        let filename = meta["filename"]
                                            .as_str()
                                            .unwrap_or("upload")
                                            .to_owned();
                                        let target_dir = meta
                                            .get("targetDir")
                                            .and_then(Value::as_str)
                                            .map(str::to_owned);
                                        upload_streams
                                            .insert(stream, (filename, target_dir, Vec::new()));
                                        let ack = encode_ndjson_frame(&PushFileAck {
                                            ok: true,
                                            resume_offset: 0,
                                        })
                                        .unwrap();
                                        let _ = server_send_bytes(&pipe, &mut ch, stream, &ack);
                                    }
                                    "pull-file" => {
                                        let path = meta["path"].as_str().unwrap().to_owned();
                                        let (filename, bytes, mtime_ms) = {
                                            let guard = fs_data.lock().unwrap();
                                            let node = guard.nodes.get(&path).unwrap();
                                            (
                                                guard.basename(&path).to_owned(),
                                                node.bytes.clone(),
                                                node.mtime_ms,
                                            )
                                        };
                                        let ack = encode_ndjson_frame(&PullFileAck {
                                            ok: true,
                                            filename,
                                            size_bytes: bytes.len() as u64,
                                            offset: 0,
                                            length: bytes.len() as u64,
                                            mtime_ms,
                                        })
                                        .unwrap();
                                        let _ = server_send_bytes(&pipe, &mut ch, stream, &ack);
                                        let _ = server_send_bytes(&pipe, &mut ch, stream, &bytes);
                                        let _ = server_send_json(
                                            &pipe,
                                            &mut ch,
                                            &json!({ "type": "stream.end", "stream": stream }),
                                        );
                                    }
                                    "pull-archive" => {
                                        let ack = encode_ndjson_frame(&PullArchiveAck {
                                            ok: true,
                                            archive_name: "Folder.zip".to_owned(),
                                            entry_count: 1,
                                        })
                                        .unwrap();
                                        let zip_stub = b"PK\x05\x06\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00";
                                        let _ = server_send_bytes(&pipe, &mut ch, stream, &ack);
                                        let _ = server_send_bytes(&pipe, &mut ch, stream, zip_stub);
                                        let _ = server_send_json(
                                            &pipe,
                                            &mut ch,
                                            &json!({ "type": "stream.end", "stream": stream }),
                                        );
                                    }
                                    _ => {}
                                }
                            } else if kind == Some("stream.end") {
                                let stream = val["stream"].as_u64().unwrap() as u32;
                                if let Some((filename, target_dir, buf)) =
                                    upload_streams.remove(&stream)
                                {
                                    let digest = sha256_hex(&buf);
                                    let saved_path = match &target_dir {
                                        Some(dir) => remote_join('/', dir, &filename),
                                        None => format!("/inbox/{filename}"),
                                    };
                                    {
                                        let mut guard = fs_data.lock().unwrap();
                                        guard.uploads.insert(saved_path.clone(), buf.clone());
                                        if target_dir.is_some() {
                                            guard.nodes.insert(
                                                saved_path.clone(),
                                                FakeNode::binary(buf.clone()),
                                            );
                                        }
                                    }
                                    let done = encode_ndjson_frame(&PushFileDone {
                                        done: true,
                                        saved_path,
                                        saved_name: filename,
                                        bytes_written: buf.len() as u64,
                                        sha256: digest,
                                    })
                                    .unwrap();
                                    let _ = server_send_bytes(&pipe, &mut ch, stream, &done);
                                    let _ = server_send_json(
                                        &pipe,
                                        &mut ch,
                                        &json!({ "type": "stream.end", "stream": stream }),
                                    );
                                }
                            }
                        }
                        ChannelMessage::Bytes { stream, data } => {
                            if let Some((_, _, buf)) = upload_streams.get_mut(&stream) {
                                buf.extend_from_slice(&data);
                                let _ = server_send_json(
                                    &pipe,
                                    &mut ch,
                                    &json!({
                                        "type": "stream.window",
                                        "stream": stream,
                                        "add": data.len(),
                                    }),
                                );
                            }
                        }
                    }
                }
            }
        });

        let mut session = SessionConfig::desktop("1.0.0", "win32", "Workstation");
        session.welcome_timeout_ms = 2_000;
        let mut cfg = SshHostHubConfig::direct(
            ChannelTarget::Ssh(SshTarget::new("dev@example.test")),
            LoopbackTarget::ipv4(22999).unwrap(),
            client_id,
            host_pub,
            session,
        );
        cfg.reconnect = ReconnectPolicy {
            auto_reconnect: false,
            initial_delay: Duration::from_millis(50),
            max_delay: Duration::from_millis(200),
            handshake_timeout: Duration::from_secs(2),
            default_request_timeout: Duration::from_secs(5),
        };
        let hub = Arc::new(SshHostHub::with_drivers(cfg, control, data).unwrap());
        let snap = hub.connect().expect("mock hub connected");
        let staging_dir = TempDir::new().expect("staging tempdir");
        Self {
            hub,
            host_id,
            generation: snap.generation,
            fs: fs_arc,
            staging_dir,
        }
    }

    fn host_files(&self) -> HostFiles {
        HostFiles::with_transfer_config(TransferControllerConfig {
            staging_base_dir: Some(self.staging_dir.path().to_path_buf()),
            default_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_secs(5),
            open_timeout: Duration::from_secs(5),
            ..TransferControllerConfig::single_host_transfer()
        })
    }

    fn call(&self, files: &mut HostFiles, op: &str, extra: Value) -> Result<Value, &'static str> {
        let mut req = json!({
            "action": "hostFiles",
            "hostId": self.host_id,
            "generation": self.generation,
            "page": 1,
            "op": op,
        });
        if let (Some(dst), Some(src)) = (req.as_object_mut(), extra.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        files.handle(Arc::clone(&self.hub), &req)
    }

    fn poll_terminal(&self, files: &mut HostFiles, ticket: &str) -> Value {
        for _ in 0..300 {
            let view = self
                .call(files, "status", json!({ "ticket": ticket }))
                .expect("status");
            if view["phase"].as_str() != Some("running") {
                return view;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("transfer did not reach terminal phase");
    }
}

impl Drop for TestHarness {
    fn drop(&mut self) {
        self.hub.close();
    }
}

fn find_entry(dir: &Value, name: &str) -> Value {
    let entries = dir["entries"].as_array().expect("entries array");
    let idx = entries
        .iter()
        .position(|e| e["name"].as_str() == Some(name))
        .expect("listed entry");
    json!({
        "revision": dir["revision"].as_u64().unwrap(),
        "index": idx,
    })
}

#[test]
fn rejects_invalid_scope_unexpected_fields_and_arbitrary_paths_before_rpc() {
    let h = TestHarness::new(0x11, FakeRemoteFs::posix(), true);
    let mut files = h.host_files();
    assert!(!files.active());

    assert_eq!(
        files.handle(
            Arc::clone(&h.hub),
            &json!({
                "action": "other",
                "hostId": h.host_id,
                "generation": h.generation,
                "page": 1,
                "op": "open",
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        files.handle(
            Arc::clone(&h.hub),
            &json!({
                "action": "hostFiles",
                "hostId": "bad\nid",
                "generation": h.generation,
                "page": 1,
                "op": "open",
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        h.call(&mut files, "open", json!({ "generation": 99 })),
        Err("session_closed")
    );
    assert_eq!(
        h.call(&mut files, "open", json!({ "page": 0 })),
        Err("invalid_request")
    );
    assert_eq!(
        h.call(&mut files, "open", json!({ "path": "/home/dev" })),
        Err("unexpected_field")
    );
    assert_eq!(
        h.call(&mut files, "inspect", json!({ "revision": 1, "index": 0 })),
        Err("conflict")
    );
    assert!(!files.active());
    assert!(h.fs.lock().unwrap().rpc_calls.is_empty());
}

#[test]
fn directory_browsing_projection_filtering_and_posix_windows_paths() {
    let h = TestHarness::new(0x21, FakeRemoteFs::posix(), true);
    h.fs.lock().unwrap().inject_malicious_list = true;
    let mut files = h.host_files();

    let dir = h.call(&mut files, "open", json!({})).expect("open");
    h.fs.lock().unwrap().inject_malicious_list = false;
    assert!(files.active());
    assert_eq!(dir["kind"], "directory");
    assert_eq!(dir["folder"], "/home/dev");
    assert_eq!(dir["skipped"], 2);
    assert_eq!(dir["parent"], true);
    let entries = dir["entries"].as_array().unwrap();
    assert!(
        !entries
            .iter()
            .any(|e| e["name"].as_str().unwrap().starts_with('.'))
    );
    assert!(
        !entries
            .iter()
            .any(|e| e.get("path").is_some() || e.get("targetKind").is_some())
    );
    assert!(!dir.to_string().contains("private.txt"));
    assert!(
        entries
            .iter()
            .any(|e| e["name"] == "link.txt" && e["protected"] == true)
    );

    // Extra raw path rejected.
    assert_eq!(
        h.call(
            &mut files,
            "list",
            json!({
                "revision": dir["revision"],
                "navigation": "child",
                "index": 0,
                "hidden": false,
                "path": "/home/dev/Folder",
            })
        ),
        Err("unexpected_field")
    );

    // Symlink navigation rejected.
    let link_ref = find_entry(&dir, "link.txt");
    assert_eq!(
        h.call(
            &mut files,
            "list",
            json!({
                "revision": link_ref["revision"],
                "index": link_ref["index"],
                "navigation": "child",
                "hidden": false,
            })
        ),
        Err("operation_restricted")
    );

    let old_note = find_entry(&dir, "note.txt");
    let folder_ref = find_entry(&dir, "Folder");
    let sub = h
        .call(
            &mut files,
            "list",
            json!({
                "revision": folder_ref["revision"],
                "index": folder_ref["index"],
                "navigation": "child",
                "hidden": false,
            }),
        )
        .expect("child");
    assert_eq!(sub["folder"], "/home/dev/Folder");
    assert_eq!(h.call(&mut files, "inspect", old_note), Err("conflict"));

    let parent = h
        .call(
            &mut files,
            "list",
            json!({
                "revision": sub["revision"],
                "navigation": "parent",
                "hidden": true,
            }),
        )
        .expect("parent");
    assert_eq!(parent["folder"], "/home/dev");
    assert!(
        parent["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == ".env" && e["protected"] == true)
    );
    assert_eq!(
        h.call(&mut files, "inspect", find_entry(&parent, ".env")),
        Err("operation_restricted")
    );

    // Root navigation to "/".
    let root_dir = h
        .call(
            &mut files,
            "list",
            json!({
                "revision": parent["revision"],
                "navigation": "root",
                "index": 2,
                "hidden": false,
            }),
        )
        .expect("root");
    assert_eq!(root_dir["folder"], "/");
    assert_eq!(root_dir["parent"], false);
    assert_eq!(
        h.call(
            &mut files,
            "list",
            json!({
                "revision": root_dir["revision"],
                "navigation": "parent",
                "hidden": false,
            })
        ),
        Err("invalid_request")
    );

    // Windows remote path semantics.
    let win = TestHarness::new(0x22, FakeRemoteFs::windows(), true);
    let mut win_files = win.host_files();
    let wdir = win
        .call(&mut win_files, "open", json!({}))
        .expect("win open");
    assert_eq!(wdir["folder"], "C:\\Users\\dev");
    assert_eq!(wdir["parent"], true);
    assert!(is_valid_location('\\', "C:\\Users\\dev"));
    assert!(is_valid_location('\\', "C:\\"));
    assert!(!is_valid_location('\\', "\\\\server\\share"));
    assert!(!is_valid_location('\\', "C:/Users/dev"));
    assert!(child_path('\\', "C:\\Users\\dev", "bad:name").is_none());
    assert!(child_path('\\', "C:\\Users\\dev", "trail.").is_none());
    assert!(is_sensitive("C:\\Users\\dev\\.config\\gcloud\\creds"));
    assert!(is_sensitive("/home/dev/server.PEM"));
    assert!(!is_sensitive("/home/dev/.git/config"));
}

#[test]
fn preview_redaction_and_confirmed_mutations_with_post_mutation_invalidation() {
    let h = TestHarness::new(0x31, FakeRemoteFs::posix(), true);
    let mut files = h.host_files();

    let dir = h.call(&mut files, "open", json!({})).expect("open");

    // Binary preview in subfolder.
    let folder_ref = find_entry(&dir, "Folder");
    let sub = h
        .call(
            &mut files,
            "list",
            json!({
                "revision": folder_ref["revision"],
                "index": folder_ref["index"],
                "navigation": "child",
                "hidden": false,
            }),
        )
        .expect("child");
    let bin = h
        .call(&mut files, "inspect", find_entry(&sub, "sample.bin"))
        .expect("binary inspect");
    assert_eq!(bin["format"], "binary");
    let huge = h
        .call(&mut files, "inspect", find_entry(&sub, "huge.txt"))
        .expect("too-large inspect");
    assert_eq!(huge["format"], "too-large");

    // Back to home.
    let mut dir = h
        .call(
            &mut files,
            "list",
            json!({
                "revision": sub["revision"],
                "navigation": "parent",
                "hidden": false,
            }),
        )
        .expect("parent");

    // Redacted file is non-editable and cannot be saved.
    let redacted = h
        .call(&mut files, "inspect", find_entry(&dir, "settings.txt"))
        .expect("redacted inspect");
    assert_eq!(redacted["format"], "text");
    assert_eq!(redacted["redacted"], true);
    assert_eq!(redacted["editable"], false);
    assert!(!redacted.to_string().contains("never-forward"));
    let settings_ref = find_entry(&dir, "settings.txt");
    assert_eq!(
        h.call(
            &mut files,
            "save",
            json!({
                "revision": settings_ref["revision"],
                "index": settings_ref["index"],
                "preview": redacted["preview"],
                "text": "change",
                "confirmed": true,
            })
        ),
        Err("conflict")
    );

    // Editable preview omits internal version token.
    let note_ref = find_entry(&dir, "note.txt");
    let first = h
        .call(&mut files, "inspect", note_ref.clone())
        .expect("inspect note");
    assert_eq!(first["text"], "before");
    assert_eq!(first["editable"], true);
    assert!(first.get("version").is_none());

    // Save validation: confirmation, secret rejection, NUL rejection, oversize rejection.
    assert_eq!(
        h.call(
            &mut files,
            "save",
            json!({
                "revision": note_ref["revision"],
                "index": note_ref["index"],
                "preview": first["preview"],
                "text": "after",
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        h.call(
            &mut files,
            "save",
            json!({
                "revision": note_ref["revision"],
                "index": note_ref["index"],
                "preview": first["preview"],
                "text": "password=synthetic-credential",
                "confirmed": true,
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        h.call(
            &mut files,
            "save",
            json!({
                "revision": note_ref["revision"],
                "index": note_ref["index"],
                "preview": first["preview"],
                "text": "bad\0text",
                "confirmed": true,
            })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        h.call(
            &mut files,
            "save",
            json!({
                "revision": note_ref["revision"],
                "index": note_ref["index"],
                "preview": first["preview"],
                "text": "a".repeat(FILE_READ_LIMIT as usize + 1),
                "confirmed": true,
            })
        ),
        Err("text_too_long")
    );

    let saved = h
        .call(
            &mut files,
            "save",
            json!({
                "revision": note_ref["revision"],
                "index": note_ref["index"],
                "preview": first["preview"],
                "text": "after",
                "confirmed": true,
            }),
        )
        .expect("save");
    assert_eq!(saved["kind"], "changed");
    assert_eq!(
        h.fs.lock().unwrap().nodes["/home/dev/note.txt"].bytes,
        b"after"
    );

    // Pre-refresh revision cannot mutate again, only refresh.
    assert_eq!(
        h.call(
            &mut files,
            "mkdir",
            json!({
                "revision": dir["revision"],
                "name": "StaleDir",
                "confirmed": true,
            })
        ),
        Err("operation_restricted")
    );
    dir = h
        .call(
            &mut files,
            "list",
            json!({
                "revision": dir["revision"],
                "navigation": "refresh",
                "hidden": false,
            }),
        )
        .expect("refresh after save");

    // mkdir rejects traversal and sensitive names, accepts valid name.
    assert_eq!(
        h.call(
            &mut files,
            "mkdir",
            json!({
                "revision": dir["revision"],
                "name": "../escape",
                "confirmed": true,
            })
        ),
        Err("invalid_path")
    );
    assert_eq!(
        h.call(
            &mut files,
            "mkdir",
            json!({
                "revision": dir["revision"],
                "name": ".ssh",
                "confirmed": true,
            })
        ),
        Err("operation_restricted")
    );
    h.call(
        &mut files,
        "mkdir",
        json!({
            "revision": dir["revision"],
            "name": "New",
            "confirmed": true,
        }),
    )
    .expect("mkdir");
    dir = h
        .call(
            &mut files,
            "list",
            json!({
                "revision": dir["revision"],
                "navigation": "refresh",
                "hidden": false,
            }),
        )
        .expect("refresh after mkdir");
    assert_eq!(
        dir["entries"][find_entry(&dir, "New")["index"].as_u64().unwrap() as usize]["kind"],
        "dir"
    );

    // Rename detects concurrent change via fs.stat -> conflict.
    let note_ref = find_entry(&dir, "note.txt");
    h.fs.lock()
        .unwrap()
        .nodes
        .get_mut("/home/dev/note.txt")
        .unwrap()
        .bytes = b"changed while confirming".to_vec();
    assert_eq!(
        h.call(
            &mut files,
            "rename",
            json!({
                "revision": note_ref["revision"],
                "index": note_ref["index"],
                "name": "copy.txt",
                "confirmed": true,
            })
        ),
        Err("conflict")
    );
    dir = h
        .call(
            &mut files,
            "list",
            json!({
                "revision": dir["revision"],
                "navigation": "refresh",
                "hidden": false,
            }),
        )
        .expect("refresh after conflict");
    let note_ref = find_entry(&dir, "note.txt");
    h.call(
        &mut files,
        "rename",
        json!({
            "revision": note_ref["revision"],
            "index": note_ref["index"],
            "name": "copy.txt",
            "confirmed": true,
        }),
    )
    .expect("rename");
    dir = h
        .call(
            &mut files,
            "list",
            json!({
                "revision": dir["revision"],
                "navigation": "refresh",
                "hidden": false,
            }),
        )
        .expect("refresh after rename");

    // Trash requires confirmation and forbids permanently.
    let copy_ref = find_entry(&dir, "copy.txt");
    assert_eq!(
        h.call(&mut files, "trash", copy_ref.clone()),
        Err("operation_restricted")
    );
    assert_eq!(
        h.call(
            &mut files,
            "trash",
            json!({
                "revision": copy_ref["revision"],
                "index": copy_ref["index"],
                "confirmed": true,
                "permanently": true,
            })
        ),
        Err("unexpected_field")
    );
    h.call(
        &mut files,
        "trash",
        json!({
            "revision": copy_ref["revision"],
            "index": copy_ref["index"],
            "confirmed": true,
        }),
    )
    .expect("trash");
    assert!(
        !h.fs
            .lock()
            .unwrap()
            .nodes
            .contains_key("/home/dev/copy.txt")
    );
}

#[test]
fn staged_upload_and_download_transfers_over_real_hub_data_lane() {
    // Peer without data-lane support fails closed before creating staging dirs.
    let no_lane = TestHarness::new(0x41, FakeRemoteFs::posix(), false);
    let mut no_lane_files = no_lane.host_files();
    assert_eq!(
        no_lane.call(
            &mut no_lane_files,
            "prepare",
            json!({ "name": "send.txt", "bytes": 16, "confirmed": true })
        ),
        Err("agent_unavailable")
    );
    assert!(!no_lane_files.active());

    let h = TestHarness::new(0x42, FakeRemoteFs::posix(), true);
    let mut files = h.host_files();
    let mut dir = h.call(&mut files, "open", json!({})).expect("open");

    let body = vec![b'a'; 137_521];
    assert_eq!(
        h.call(
            &mut files,
            "prepare",
            json!({ "name": "send.txt", "bytes": 100 })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        h.call(
            &mut files,
            "prepare",
            json!({
                "name": "send.txt",
                "bytes": body.len(),
                "confirmed": true,
                "localPath": "/tmp/evil",
            })
        ),
        Err("unexpected_field")
    );
    assert_eq!(
        h.call(
            &mut files,
            "prepare",
            json!({ "name": ".env", "bytes": 10, "confirmed": true })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        h.call(
            &mut files,
            "prepare",
            json!({ "name": "send.txt", "bytes": MAX_TRANSFER_BYTES + 1, "confirmed": true })
        ),
        Err("operation_restricted")
    );
    assert!(h.fs.lock().unwrap().data_streams.is_empty());

    // Upload to remote inbox (no revision) and to current folder (with revision).
    for rev in [None, Some(dir["revision"].as_u64().unwrap())] {
        let mut prep = json!({
            "name": "send.txt",
            "bytes": body.len(),
            "confirmed": true,
        });
        if let Some(r) = rev {
            prep["revision"] = json!(r);
        }
        let staged = h.call(&mut files, "prepare", prep).expect("prepare");
        assert_eq!(staged["kind"], "transfer");
        assert_eq!(staged["phase"], "stage");
        let ticket = staged["ticket"].as_str().unwrap().to_owned();
        let stage_dir = PathBuf::from(staged["directory"].as_str().unwrap());
        assert!(stage_dir.is_dir());

        assert_eq!(
            h.call(
                &mut files,
                "start",
                json!({ "ticket": "wrong", "confirmed": true })
            ),
            Err("conflict")
        );
        assert_eq!(
            h.call(&mut files, "start", json!({ "ticket": ticket })),
            Err("operation_restricted")
        );

        fs::write(stage_dir.join("payload"), &body).expect("write payload");
        let started = h
            .call(
                &mut files,
                "start",
                json!({ "ticket": ticket, "confirmed": true }),
            )
            .expect("start");
        assert_eq!(started["phase"], "running");
        let done = h.poll_terminal(&mut files, &ticket);
        assert_eq!(done["phase"], "done");
        assert!(done.get("directory").is_none());

        let released = h
            .call(&mut files, "release", json!({ "ticket": ticket }))
            .expect("release");
        assert_eq!(released["kind"], "released");
        assert!(!stage_dir.exists());
        assert_eq!(
            h.call(&mut files, "status", json!({ "ticket": ticket })),
            Err("invalid_request")
        );
    }

    {
        let guard = h.fs.lock().unwrap();
        assert_eq!(guard.uploads["/inbox/send.txt"], body);
        assert_eq!(guard.uploads["/home/dev/send.txt"], body);
        assert!(guard.data_streams[0].get("targetDir").is_none());
        assert_eq!(guard.data_streams[0]["overwrite"], "rename");
        assert_eq!(guard.data_streams[1]["targetDir"], "/home/dev");
    }

    // Wrong payload size fails without opening any new Data Lane stream.
    let stream_count_before = h.fs.lock().unwrap().data_streams.len();
    let bad = h
        .call(
            &mut files,
            "prepare",
            json!({ "name": "send.txt", "bytes": 5, "confirmed": true }),
        )
        .expect("prepare bad");
    let bad_ticket = bad["ticket"].as_str().unwrap().to_owned();
    let bad_dir = PathBuf::from(bad["directory"].as_str().unwrap());
    fs::write(bad_dir.join("payload"), b"way-more-than-five-bytes").unwrap();
    h.call(
        &mut files,
        "start",
        json!({ "ticket": bad_ticket, "confirmed": true }),
    )
    .expect("start bad");
    assert_eq!(h.poll_terminal(&mut files, &bad_ticket)["phase"], "failed");
    h.call(&mut files, "release", json!({ "ticket": bad_ticket }))
        .expect("release bad");
    assert!(!bad_dir.exists());
    assert_eq!(h.fs.lock().unwrap().data_streams.len(), stream_count_before);

    // Refresh to list uploaded send.txt, then download both file and directory archive.
    dir = h
        .call(
            &mut files,
            "list",
            json!({
                "revision": dir["revision"],
                "navigation": "refresh",
                "hidden": false,
            }),
        )
        .expect("refresh");
    let send_ref = find_entry(&dir, "send.txt");
    assert_eq!(
        h.call(&mut files, "download", send_ref.clone()),
        Err("operation_restricted")
    );
    assert_eq!(
        h.call(
            &mut files,
            "download",
            json!({
                "revision": send_ref["revision"],
                "index": send_ref["index"],
                "confirmed": true,
                "destPath": "/tmp/evil",
            })
        ),
        Err("unexpected_field")
    );

    for name in ["send.txt", "Folder"] {
        let row = find_entry(&dir, name);
        let dl = h
            .call(
                &mut files,
                "download",
                json!({
                    "revision": row["revision"],
                    "index": row["index"],
                    "confirmed": true,
                }),
            )
            .expect("download");
        let ticket = dl["ticket"].as_str().unwrap().to_owned();
        let ready = h.poll_terminal(&mut files, &ticket);
        assert_eq!(ready["phase"], "save");
        let save_dir = PathBuf::from(ready["directory"].as_str().unwrap());
        let payload = fs::read(save_dir.join("payload")).expect("read downloaded payload");
        if name == "send.txt" {
            assert_eq!(payload, body);
        } else {
            assert_eq!(&payload[..2], b"PK");
        }
        h.call(&mut files, "release", json!({ "ticket": ticket }))
            .expect("release download");
        assert!(!save_dir.exists());
    }

    // Whole-folder archive download (no index).
    let folder_dl = h
        .call(
            &mut files,
            "download",
            json!({
                "revision": dir["revision"],
                "confirmed": true,
            }),
        )
        .expect("folder archive download");
    let folder_ticket = folder_dl["ticket"].as_str().unwrap().to_owned();
    let folder_ready = h.poll_terminal(&mut files, &folder_ticket);
    assert_eq!(folder_ready["phase"], "save");
    let folder_save_dir = PathBuf::from(folder_ready["directory"].as_str().unwrap());
    assert_eq!(
        &fs::read(folder_save_dir.join("payload")).unwrap()[..2],
        b"PK"
    );
    h.call(&mut files, "release", json!({ "ticket": folder_ticket }))
        .expect("release folder archive");
    assert!(!folder_save_dir.exists());
}

#[test]
fn lifecycle_dismiss_hub_events_unrelated_host_and_close_cleanup() {
    let h = TestHarness::new(0x51, FakeRemoteFs::posix(), true);
    let mut files = h.host_files();

    // Direct prepare without open establishes scope; unrelated dismiss does not clear it.
    let staged = h
        .call(
            &mut files,
            "prepare",
            json!({ "name": "direct.txt", "bytes": 4, "confirmed": true }),
        )
        .expect("direct prepare");
    assert!(files.active());
    let stage_dir = PathBuf::from(staged["directory"].as_str().unwrap());
    assert!(stage_dir.is_dir());

    let other_page_dismiss = h
        .call(&mut files, "dismiss", json!({ "page": 9 }))
        .expect("dismiss other page");
    assert_eq!(other_page_dismiss["kind"], "closed");
    assert!(files.active());
    assert!(stage_dir.is_dir());

    // Non-lifecycle and other-host events do not clear active scope.
    files.on_hub_event(&HubEvent::Pong {
        generation: h.generation,
        host_id: h.host_id.clone(),
        rtt_ms: 5,
    });
    files.on_hub_event(&HubEvent::Closed {
        generation: 1,
        host_id: Some("other-host-id".to_owned()),
    });
    assert!(files.active());
    assert!(stage_dir.is_dir());

    // Matching scope dismiss cleans staging dir and clears active state.
    let dismissed = h
        .call(&mut files, "dismiss", json!({}))
        .expect("dismiss current");
    assert_eq!(dismissed["kind"], "closed");
    assert!(!files.active());
    assert!(!stage_dir.exists());

    // Active host disconnect event clears scope and deletes staging dir.
    let staged2 = h
        .call(
            &mut files,
            "prepare",
            json!({ "name": "ev.txt", "bytes": 4, "confirmed": true }),
        )
        .expect("prepare 2");
    let stage_dir2 = PathBuf::from(staged2["directory"].as_str().unwrap());
    assert!(stage_dir2.is_dir());
    files.on_hub_event(&HubEvent::Disconnected {
        generation: h.generation,
        host_id: Some(h.host_id.clone()),
        reason: Some(ClosingReason::Stopping),
        resumable: true,
    });
    assert!(!files.active());
    assert!(!stage_dir2.exists());

    // StateChanged out of Online also clears active scope and staging dir.
    let staged_reconn = h
        .call(
            &mut files,
            "prepare",
            json!({ "name": "reconn.txt", "bytes": 4, "confirmed": true }),
        )
        .expect("prepare reconn");
    let reconn_dir = PathBuf::from(staged_reconn["directory"].as_str().unwrap());
    assert!(reconn_dir.is_dir());
    files.on_hub_event(&HubEvent::StateChanged {
        state: HubState::Reconnecting,
        generation: h.generation,
        host_id: Some(h.host_id.clone()),
        error: None,
    });
    assert!(!files.active());
    assert!(!reconn_dir.exists());

    // close() cleans up orphan staging dir and permanently closes the adapter.
    let staged3 = h
        .call(
            &mut files,
            "prepare",
            json!({ "name": "orphan.txt", "bytes": 4, "confirmed": true }),
        )
        .expect("prepare 3");
    let stage_dir3 = PathBuf::from(staged3["directory"].as_str().unwrap());
    assert!(stage_dir3.is_dir());
    files.close();
    assert!(!files.active());
    assert!(!stage_dir3.exists());
    assert_eq!(h.call(&mut files, "open", json!({})), Err("session_closed"));
    assert_eq!(
        h.call(&mut files, "dismiss", json!({})),
        Err("session_closed")
    );
}
