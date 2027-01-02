//! Only opt-in clients start a child process. Project paths, agent choices and
//! prompts travel on the private pipe, never on the command line.
use async_channel::{Receiver, Sender, WeakReceiver, WeakSender, bounded};
use serde::Deserialize;
use std::{
    cell::RefCell,
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

use super::{CommandLine, Response, Update, VERSION, services};

mod broker;

pub(super) type Event = Result<Response, &'static str>;
const MAX_FRAME: u64 = 16 * 1024 * 1024;
const BINARY_MAGIC: [u8; 3] = [0x00, b'K', b'B'];
const BINARY_HEADER_LEN: usize = 12;
const MAX_BINARY_META: usize = 16 * 1024;
const MAX_BINARY_PAYLOAD: usize = 4 * 1024 * 1024;
const LIVE_SHUTDOWN: Duration = Duration::from_secs(10);
const REAP_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BinaryEnvelope {
    v: u8,
    op: String,
    id: usize,
    service: services::BinaryService,
    token: u32,
    data: serde_json::Value,
}

#[derive(Clone, Copy)]
pub(super) enum Target {
    Test,
    Live { zh: bool },
    LiveWithLanguage { system_zh: bool, launch_zh: bool },
}

impl Target {
    fn command(self) -> Result<Command, &'static str> {
        let mut node = if cfg!(feature = "bundled-host") {
            let path = std::env::current_exe().map_err(|_| "missing_runtime")?;
            #[cfg(unix)]
            let path = std::fs::canonicalize(&path).unwrap_or(path);
            self.bundled_command(path.parent().ok_or("missing_runtime")?)?
        } else {
            let mut node = Command::new("node");
            node.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
            match self {
                Self::Test => node.arg("native/desktop/preview/run.mjs"),
                Self::Live { .. } | Self::LiveWithLanguage { .. } => node
                    .args(["--optimize-for-size", "--expose-gc"])
                    .arg("native/desktop/preview/run-live.mjs"),
            };
            node
        };
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            node.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        node.stdin(Stdio::piped()).stdout(Stdio::piped());
        node.env_remove("KETTU_GPUI_DEBUG_RUN");
        if let Self::Live { zh } | Self::LiveWithLanguage { system_zh: zh, .. } = self {
            // The host additionally consumes a short-lived profile marker
            // written by an explicit native confirmation. Neither suffices alone.
            if std::env::args_os().any(|arg| arg == "--debug-run") {
                node.env("KETTU_GPUI_DEBUG_RUN", "1");
            }
            node.arg(if zh { "zh-CN" } else { "en" })
                .stderr(Stdio::null());
            if let Self::LiveWithLanguage { launch_zh, .. } = self {
                node.arg(if launch_zh { "zh-CN" } else { "en" });
            }
        }
        Ok(node)
    }

    fn bundled_command(self, root: &Path) -> Result<Command, &'static str> {
        if matches!(self, Self::Test) {
            return Err("unsupported_op");
        }
        // Do not search the launch directory, PATH or a development checkout.
        let runtime = bundled_runtime_dir(root).ok_or("missing_runtime")?;
        let node = runtime.join(if cfg!(windows) { "node.exe" } else { "node" });
        let entry = runtime.join("desktop.cjs");
        let mut cmd = Command::new(node);
        cmd.current_dir(runtime)
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH")
            .arg("--no-global-search-paths")
            .args(["--optimize-for-size", "--expose-gc"])
            .arg(entry);
        Ok(cmd)
    }

    fn shutdown_timeout(self) -> Duration {
        // The persistent host must also flush its thread store and stop real agents.
        match self {
            Self::Test => Duration::from_secs(3),
            Self::Live { .. } | Self::LiveWithLanguage { .. } => LIVE_SHUTDOWN,
        }
    }

    fn allows_binary(self) -> bool {
        !matches!(self, Self::Test)
    }
}

fn bundled_runtime_dir(root: &Path) -> Option<PathBuf> {
    let node_name = if cfg!(windows) { "node.exe" } else { "node" };
    let valid = |dir: PathBuf| {
        (dir.join(node_name).is_file() && dir.join("desktop.cjs").is_file()).then_some(dir)
    };
    if let Some(dir) = valid(root.join("runtime")) {
        return Some(dir);
    }
    if root.file_name().and_then(|name| name.to_str()) == Some("MacOS")
        && let Some(contents) = root.parent()
    {
        return valid(contents.join("Resources").join("runtime"));
    }
    None
}

pub(super) struct Connection {
    pub commands: Sender<CommandLine>,
    pub events: Receiver<Event>,
    pub exited: Receiver<Result<(), &'static str>>,
}

impl Connection {
    pub fn close(&self) {
        self.commands.close();
        // Release a reader waiting for space even if the UI has stopped draining events.
        self.events.close();
    }
}

// The last window may be gone before GPUI runs its short quit callbacks.
// Keep only weak pipe ends so a reconnect can still drop the old connection.
#[derive(Clone, Default)]
pub(crate) struct Shutdown(Rc<RefCell<Vec<PendingHost>>>);

struct PendingHost {
    commands: WeakSender<CommandLine>,
    events: WeakReceiver<Event>,
    exited: Receiver<Result<(), &'static str>>,
}

impl Shutdown {
    pub(super) fn track(&self, host: &Connection) {
        let mut pending = self.0.borrow_mut();
        pending.retain(|item| !item.exited.is_closed());
        pending.push(PendingHost {
            commands: host.commands.downgrade(),
            events: host.events.downgrade(),
            exited: host.exited.clone(),
        });
    }

    #[cfg(feature = "visual-tests")]
    pub(super) fn stop_isolated(&self, host: &Connection) -> Receiver<Result<(), &'static str>> {
        // The workspace check awaits this result before deleting its profile.
        // Leave exactly one consumer for each worker's exit status.
        self.0
            .borrow_mut()
            .retain(|item| !item.exited.same_channel(&host.exited));
        host.close();
        host.exited.clone()
    }

    /// Called after the UI loop exits. Close all pipes first so independent
    /// hosts can flush their stores concurrently before the launcher returns.
    pub(crate) fn finish(&self) -> Result<(), &'static str> {
        let pending = self.0.take();
        for host in &pending {
            if let Some(commands) = host.commands.upgrade() {
                commands.close();
            }
            if let Some(events) = host.events.upgrade() {
                events.close();
            }
        }
        // The transport enforces the child deadline. Allow one more second
        // to reap a terminated child and join its reader, even on a stuck pipe.
        let deadline = Instant::now() + LIVE_SHUTDOWN + Duration::from_secs(1);
        while pending.iter().any(|host| !host.exited.is_closed()) {
            if Instant::now() >= deadline {
                return Err("Timed out waiting for the agent host to exit");
            }
            thread::sleep(REAP_INTERVAL);
        }
        for host in pending {
            host.exited
                .try_recv()
                .map_err(|_| "Agent host worker stopped unexpectedly")??;
        }
        Ok(())
    }
}

pub(super) fn connect(target: Target) -> Connection {
    connect_command(target, None)
}

#[cfg(feature = "visual-tests")]
pub(super) fn isolated(profile: &Path, zh: bool) -> Connection {
    connect_command(Target::Live { zh }, Some(profile.to_owned()))
}

fn connect_command(target: Target, profile: Option<PathBuf>) -> Connection {
    let (commands, requests) = bounded(32);
    let (responses, events) = bounded(64);
    let (done, exited) = bounded(1);
    thread::spawn(move || {
        let result = if matches!(target, Target::Test) {
            serve(target, profile, &requests, &responses)
        } else {
            broker::run(target, profile, &requests, &responses)
        };
        if let Err(error) = result {
            fail(&requests, &responses, error);
        }
        let _ = done.try_send(result);
        done.close();
    });
    Connection {
        commands,
        events,
        exited,
    }
}

// A broken pipe can wake both threads. Only the first failure is actionable.
// A user-initiated close must not turn the resulting EOF into a second error.
fn fail(requests: &Receiver<CommandLine>, responses: &Sender<Event>, reason: &'static str) {
    if requests.close() {
        let _ = responses.send_blocking(Err(reason));
    }
}

fn peek_first_byte(input: &mut impl BufRead) -> Result<Option<u8>, &'static str> {
    loop {
        match input.fill_buf() {
            Ok([]) => return Ok(None),
            Ok(buf) => return Ok(Some(buf[0])),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("Agent host read failed"),
        }
    }
}

fn read_exact_checked(input: &mut impl BufRead, buf: &mut [u8]) -> Result<(), &'static str> {
    input.read_exact(buf).map_err(|err| {
        if err.kind() == io::ErrorKind::UnexpectedEof {
            "Incomplete or oversized agent host frame"
        } else {
            "Agent host read failed"
        }
    })
}

fn read_binary_frame(input: &mut impl BufRead, buf: &mut Vec<u8>) -> Event {
    let mut header = [0u8; BINARY_HEADER_LEN];
    read_exact_checked(input, &mut header)?;
    if header[..3] != BINARY_MAGIC {
        return Err("Invalid agent host frame");
    }
    if header[3] != VERSION {
        return Err("Incompatible agent host version");
    }
    let meta_len = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
    let payload_len = u32::from_be_bytes([header[8], header[9], header[10], header[11]]) as usize;
    if !(2..=MAX_BINARY_META).contains(&meta_len)
        || payload_len == 0
        || payload_len > MAX_BINARY_PAYLOAD
    {
        return Err("Incomplete or oversized agent host frame");
    }
    buf.clear();
    buf.resize(meta_len, 0);
    read_exact_checked(input, buf)?;
    let BinaryEnvelope {
        v,
        op,
        id,
        service,
        token,
        data: _data,
    } = serde_json::from_slice(buf).map_err(|_| "Invalid agent host frame")?;
    if v != VERSION {
        return Err("Incompatible agent host version");
    }
    if op != "binary" || id != 0 || token != 0 {
        return Err("Invalid agent host frame");
    }
    // Drain legacy desktop frames without queuing their contents on the UI thread.
    buf.resize(payload_len, 0);
    read_exact_checked(input, buf)?;
    Ok(Response {
        v: VERSION,
        update: Update::ServiceBinary(services::BinaryFrame {
            id,
            service,
            #[cfg(test)]
            data: _data,
            #[cfg(test)]
            payload: buf.clone(),
        }),
    })
}

fn read_frame(input: &mut impl BufRead, line: &mut Vec<u8>, allow_binary: bool) -> Event {
    let Some(first) = peek_first_byte(input)? else {
        return Err("Agent host disconnected");
    };
    if first == BINARY_MAGIC[0] {
        if !allow_binary {
            return Err("Invalid agent host frame");
        }
        return read_binary_frame(input, line);
    }
    line.clear();
    let n = input
        .take(MAX_FRAME)
        .read_until(b'\n', line)
        .map_err(|_| "Agent host read failed")?;
    if n == 0 {
        return Err("Agent host disconnected");
    }
    if line.last() != Some(&b'\n') {
        return Err("Incomplete or oversized agent host frame");
    }
    let frame: Response = serde_json::from_slice(line).map_err(|_| "Invalid agent host frame")?;
    if frame.v != VERSION {
        return Err("Incompatible agent host version");
    }
    Ok(frame)
}

fn write_frame(output: &mut impl Write, request: &impl serde::Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *output, request)?;
    output.write_all(b"\n")?;
    output.flush()
}

fn read_responses(
    input: &mut impl BufRead,
    pending: &Receiver<CommandLine>,
    tx: &Sender<Event>,
    allow_binary: bool,
) -> Result<(), &'static str> {
    let mut line = Vec::new();
    while !pending.is_closed() {
        match read_frame(input, &mut line, allow_binary) {
            Ok(frame) => {
                if tx.send_blocking(Ok(frame)).is_err() {
                    pending.close();
                    break;
                }
            }
            Err(error) => {
                fail(pending, tx, error);
                break;
            }
        }
    }
    // The host may still flush its initial catalog or a final event after
    // stdin closes. Keep stdout open until EOF without decoding or queueing
    // any more events. The writer thread enforces the child exit deadline.
    io::copy(input, &mut io::sink()).map_err(|_| "Failed to drain agent host output")?;
    Ok(())
}

fn serve(
    target: Target,
    profile: Option<PathBuf>,
    requests: &Receiver<CommandLine>,
    responses: &Sender<Event>,
) -> Result<(), &'static str> {
    let mut child = spawn(target, profile.as_deref(), false)?;
    let mut input = BufReader::new(child.stdout.take().expect("piped stdout"));
    let mut output = BufWriter::new(child.stdin.take().expect("piped stdin"));
    let pending = requests.clone();
    let tx = responses.clone();
    let allow_binary = target.allows_binary();
    let reader = thread::spawn(move || read_responses(&mut input, &pending, &tx, allow_binary));
    while let Ok(request) = requests.recv_blocking() {
        // Closing a channel leaves queued commands readable. Never send these
        // into a session after closing or on a partially failed connection.
        if requests.is_closed() {
            break;
        }
        if write_frame(&mut output, &request).is_err() {
            fail(requests, responses, "Agent host write failed");
            break;
        }
    }
    // Each frame has already flushed. Drop unsent bytes on write failure
    // instead of letting BufWriter retry during drop.
    drop(output.into_parts());
    reap(target, child, reader)
}

// Source runs have the same host entry as the compatibility package. Only an
// explicit external account request may start it on the native source path.
const EXTERNAL_BOT_HOST: bool = cfg!(feature = "compat-host") || !cfg!(feature = "bundled-host");

fn external_bot_host_available(target: Target) -> bool {
    if cfg!(feature = "bundled-host") {
        return EXTERNAL_BOT_HOST && target.command().is_ok();
    }
    // Check source prerequisites before releasing the native profile.
    let entry = Path::new(env!("CARGO_MANIFEST_DIR")).join("preview/run-live.mjs");
    let node = if cfg!(windows) { "node.exe" } else { "node" };
    entry.is_file()
        && std::env::var_os("PATH")
            .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(node).is_file()))
}

fn spawn(
    target: Target,
    profile: Option<&Path>,
    managed: bool,
) -> Result<std::process::Child, &'static str> {
    if !matches!(target, Target::Test)
        && !cfg!(feature = "compat-host")
        && !(managed && EXTERNAL_BOT_HOST)
    {
        return Err("unsupported_op");
    }
    let mut command = target.command()?;
    if let Some(profile) = profile {
        command.env("KETTU_GPUI_DATA_DIR", profile);
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                command.env_remove(key);
            }
        }
    }
    if managed {
        command.env("KETTU_GPUI_SIDECAR", "1");
    }
    command.spawn().map_err(|_| {
        if cfg!(feature = "bundled-host") {
            "missing_runtime"
        } else {
            "Could not start the Node agent host"
        }
    })
}

fn reap(
    target: Target,
    mut child: std::process::Child,
    reader: thread::JoinHandle<Result<(), &'static str>>,
) -> Result<(), &'static str> {
    let end = Instant::now() + target.shutdown_timeout();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < end => thread::sleep(REAP_INTERVAL),
            _ => {
                let _ = child.kill();
                break child.wait().map_err(|_| "Could not stop agent host")?;
            }
        }
    };
    reader
        .join()
        .map_err(|_| "Agent host reader stopped unexpectedly")??;
    if !status.success() {
        return Err("Agent host did not exit cleanly");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{Request, Update};

    struct Worker {
        requests: Receiver<CommandLine>,
        responses: Sender<Event>,
        done: Sender<Result<(), &'static str>>,
    }

    #[test]
    fn shutdown_drains_output_even_when_the_last_frame_cannot_reach_the_window() {
        for close_before_read in [false, true] {
            let (commands, pending) = bounded(1);
            let (tx, events) = bounded(1);
            events.close();
            if close_before_read {
                commands.close();
            }
            let mut input = &b"{\"v\":1,\"op\":\"ready\"}\nremaining output"[..];
            read_responses(&mut input, &pending, &tx, true).unwrap();
            assert!(input.is_empty());
            assert!(commands.is_closed() && events.is_empty());
        }
    }

    fn tracked_host(shutdown: &Shutdown) -> (Connection, Worker) {
        let (commands, requests) = bounded(1);
        let (responses, events) = bounded(1);
        let (done, exited) = bounded(1);
        let host = Connection {
            commands,
            events,
            exited,
        };
        shutdown.track(&host);
        (
            host,
            Worker {
                requests,
                responses,
                done,
            },
        )
    }

    #[test]
    fn shutdown_closes_all_pipes_before_waiting_for_each_host() {
        let shutdown = Shutdown::default();
        let (first, a) = tracked_host(&shutdown);
        let (second, b) = tracked_host(&shutdown);
        let worker = thread::spawn(move || {
            // Neither worker finishes until both have received EOF.
            assert!(a.requests.recv_blocking().is_err());
            assert!(b.requests.recv_blocking().is_err());
            a.done.try_send(Ok(())).unwrap();
            b.done.try_send(Err("cleanup failed")).unwrap();
            (a.responses, b.responses)
        });
        assert_eq!(shutdown.finish(), Err("cleanup failed"));
        let (a, b) = worker.join().unwrap();
        assert!(a.is_closed() && b.is_closed());
        assert!(first.commands.is_closed() && second.commands.is_closed());
    }

    #[test]
    fn tracking_allows_drop_and_forgets_a_failed_host_after_reconnect() {
        let shutdown = Shutdown::default();
        let (old, worker) = tracked_host(&shutdown);
        drop(old);
        assert!(worker.requests.is_closed() && worker.responses.is_closed());
        worker.done.try_send(Err("previous failure")).unwrap();
        drop(worker);
        let (_new, live) = tracked_host(&shutdown);
        live.done.try_send(Ok(())).unwrap();
        drop(live);
        shutdown.finish().unwrap();
    }

    #[test]
    fn a_missing_worker_result_is_not_a_clean_exit() {
        let shutdown = Shutdown::default();
        let (_host, worker) = tracked_host(&shutdown);
        drop(worker);
        assert_eq!(
            shutdown.finish(),
            Err("Agent host worker stopped unexpectedly")
        );
    }

    #[cfg(feature = "visual-tests")]
    #[test]
    fn the_isolated_workspace_owns_its_exit_result() {
        let shutdown = Shutdown::default();
        let (host, worker) = tracked_host(&shutdown);
        let exited = shutdown.stop_isolated(&host);
        assert!(worker.requests.is_closed() && worker.responses.is_closed());
        worker.done.try_send(Ok(())).unwrap();
        drop(worker);
        exited.try_recv().unwrap().unwrap();
        shutdown.finish().unwrap();
    }

    #[test]
    fn requires_the_protocol_version_and_a_complete_frame() {
        let mut input =
            &b"{\"v\":1,\"op\":\"ready\"}\n{\"v\":2,\"op\":\"ready\"}\n{\"v\":1,\"op\":\"ready\"}"
                [..];
        let mut buf = Vec::new();
        assert!(matches!(
            read_frame(&mut input, &mut buf, true).unwrap().update,
            Update::Ready
        ));
        assert!(read_frame(&mut input, &mut buf, true).is_err());
        assert!(read_frame(&mut input, &mut buf, true).is_err());
    }

    struct ChunkedReader<'a> {
        bytes: &'a [u8],
        pos: usize,
        chunk: usize,
    }

    impl Read for ChunkedReader<'_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.pos >= self.bytes.len() {
                return Ok(0);
            }
            let n = out.len().min(self.chunk).min(self.bytes.len() - self.pos);
            out[..n].copy_from_slice(&self.bytes[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    fn encode_binary_frame(version: u8, meta: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(BINARY_HEADER_LEN + meta.len() + payload.len());
        out.extend_from_slice(&BINARY_MAGIC);
        out.push(version);
        out.extend_from_slice(&(meta.len() as u32).to_be_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(meta);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn binary_frames_interleave_cleanly_with_json_across_fragmented_reads() {
        let meta1 = br#"{"v":1,"op":"binary","id":0,"service":"rd","token":0,"data":{"event":"frame","sessionSeq":1,"hostId":"h1","seq":10}}"#;
        let payload1 = b"\xff\xd8\xff\n{\"v\":1}\0KB\x01\xff\xd9";
        let meta2 = br#"{"v":1,"op":"binary","id":0,"service":"rd","token":0,"data":{"event":"frame","sessionSeq":1,"hostId":"h1","seq":11}}"#;
        let payload2 = b"\xff\xd8\xff\x00\x0a\x7b\x7d\xff\xd9";

        let mut wire = Vec::new();
        wire.extend_from_slice(b"{\"v\":1,\"op\":\"ready\"}\n");
        wire.extend_from_slice(&encode_binary_frame(VERSION, meta1, payload1));
        wire.extend_from_slice(&encode_binary_frame(VERSION, meta2, payload2));
        wire.extend_from_slice(b"{\"v\":1,\"op\":\"accepted\",\"id\":0}\n");

        for chunk in [1usize, 3, 7, wire.len()] {
            let mut reader = BufReader::with_capacity(
                chunk.max(1),
                ChunkedReader {
                    bytes: &wire,
                    pos: 0,
                    chunk,
                },
            );
            let mut buf = Vec::new();

            assert!(matches!(
                read_frame(&mut reader, &mut buf, true).unwrap().update,
                Update::Ready
            ));
            match read_frame(&mut reader, &mut buf, true).unwrap().update {
                Update::ServiceBinary(frame) => {
                    assert_eq!(frame.id, 0);
                    assert_eq!(frame.service, services::BinaryService::Rd);
                    assert_eq!(frame.data["seq"], 10);
                    assert_eq!(frame.payload, payload1);
                }
                _ => panic!("expected first binary frame"),
            }
            match read_frame(&mut reader, &mut buf, true).unwrap().update {
                Update::ServiceBinary(frame) => {
                    assert_eq!(frame.data["seq"], 11);
                    assert_eq!(frame.payload, payload2);
                }
                _ => panic!("expected second binary frame"),
            }
            assert!(matches!(
                read_frame(&mut reader, &mut buf, true).unwrap().update,
                Update::Accepted { id: 0 }
            ));
            assert_eq!(
                read_frame(&mut reader, &mut buf, true).err(),
                Some("Agent host disconnected")
            );
        }
    }

    #[test]
    fn binary_frame_reader_enforces_mode_version_bounds_and_truncation() {
        let valid_meta =
            br#"{"v":1,"op":"binary","id":0,"service":"rd","token":0,"data":{"event":"frame"}}"#;
        let valid_wire = encode_binary_frame(VERSION, valid_meta, b"\xff\xd8\xff\xd9");

        let mut buf = Vec::new();
        // Test host mode must reject binary frames.
        assert_eq!(
            read_frame(&mut &valid_wire[..], &mut buf, false).err(),
            Some("Invalid agent host frame")
        );
        // Wrong magic bytes after leading NUL.
        let mut bad_magic = valid_wire.clone();
        bad_magic[1] = b'X';
        assert_eq!(
            read_frame(&mut &bad_magic[..], &mut buf, true).err(),
            Some("Invalid agent host frame")
        );
        // Wrong protocol version in binary header.
        let bad_ver = encode_binary_frame(2, valid_meta, b"\xff\xd8\xff\xd9");
        assert_eq!(
            read_frame(&mut &bad_ver[..], &mut buf, true).err(),
            Some("Incompatible agent host version")
        );
        // Zero and oversized payload/meta lengths are rejected before reading body.
        let mut oversized_payload = Vec::from([0x00, b'K', b'B', VERSION]);
        oversized_payload.extend_from_slice(&2u32.to_be_bytes());
        oversized_payload.extend_from_slice(&((MAX_BINARY_PAYLOAD as u32) + 1).to_be_bytes());
        assert_eq!(
            read_frame(&mut &oversized_payload[..], &mut buf, true).err(),
            Some("Incomplete or oversized agent host frame")
        );
        let mut zero_payload = Vec::from([0x00, b'K', b'B', VERSION]);
        zero_payload.extend_from_slice(&(valid_meta.len() as u32).to_be_bytes());
        zero_payload.extend_from_slice(&0u32.to_be_bytes());
        assert_eq!(
            read_frame(&mut &zero_payload[..], &mut buf, true).err(),
            Some("Incomplete or oversized agent host frame")
        );
        let mut oversized_meta = Vec::from([0x00, b'K', b'B', VERSION]);
        oversized_meta.extend_from_slice(&((MAX_BINARY_META as u32) + 1).to_be_bytes());
        oversized_meta.extend_from_slice(&4u32.to_be_bytes());
        assert_eq!(
            read_frame(&mut &oversized_meta[..], &mut buf, true).err(),
            Some("Incomplete or oversized agent host frame")
        );
        // Truncated payload reports incomplete frame.
        assert_eq!(
            read_frame(&mut &valid_wire[..valid_wire.len() - 1], &mut buf, true).err(),
            Some("Incomplete or oversized agent host frame")
        );
        // Non-zero token, unknown service, or unexpected envelope field rejected.
        for bad_meta in [
            &br#"{"v":1,"op":"binary","id":1,"service":"rd","token":0,"data":{}}"#[..],
            &br#"{"v":1,"op":"binary","id":0,"service":"rd","token":1,"data":{}}"#[..],
            &br#"{"v":1,"op":"binary","id":0,"service":"files","token":0,"data":{}}"#[..],
            &br#"{"v":1,"op":"binary","id":0,"service":"rd","token":0,"data":{},"extra":1}"#[..],
        ] {
            let wire = encode_binary_frame(VERSION, bad_meta, b"\xff\xd8\xff\xd9");
            assert_eq!(
                read_frame(&mut &wire[..], &mut buf, true).err(),
                Some("Invalid agent host frame")
            );
        }
    }

    #[test]
    fn prompt_newlines_cannot_form_commands() {
        let mut buf = Vec::new();
        let text = "hello\n{\"op\":\"cancel\"}\n你好";
        write_frame(
            &mut buf,
            &CommandLine {
                v: VERSION,
                id: 3,
                request: Request::Prompt { text: text.into() },
            },
        )
        .unwrap();
        assert_eq!(buf.iter().filter(|&&c| c == b'\n').count(), 1);
        let data = serde_json::from_slice::<serde_json::Value>(&buf).unwrap();
        assert_eq!(
            data,
            serde_json::json!({"v":1,"op":"prompt","id":3,"text":text})
        );
    }

    #[test]
    #[cfg(not(feature = "bundled-host"))]
    fn only_live_launches_the_real_host_with_a_known_locale() {
        for (target, args) in [
            (Target::Test, vec!["native/desktop/preview/run.mjs"]),
            (
                Target::LiveWithLanguage {
                    system_zh: false,
                    launch_zh: true,
                },
                vec![
                    "--optimize-for-size",
                    "--expose-gc",
                    "native/desktop/preview/run-live.mjs",
                    "en",
                    "zh-CN",
                ],
            ),
            (
                Target::LiveWithLanguage {
                    system_zh: true,
                    launch_zh: false,
                },
                vec![
                    "--optimize-for-size",
                    "--expose-gc",
                    "native/desktop/preview/run-live.mjs",
                    "zh-CN",
                    "en",
                ],
            ),
            (
                Target::Live { zh: true },
                vec![
                    "--optimize-for-size",
                    "--expose-gc",
                    "native/desktop/preview/run-live.mjs",
                    "zh-CN",
                ],
            ),
            (
                Target::Live { zh: false },
                vec![
                    "--optimize-for-size",
                    "--expose-gc",
                    "native/desktop/preview/run-live.mjs",
                    "en",
                ],
            ),
        ] {
            let command = target.command().unwrap();
            assert_eq!(command.get_program(), "node");
            assert_eq!(command.get_args().collect::<Vec<_>>(), args);
        }
    }

    #[test]
    fn packaged_launch_requires_the_adjacent_host_and_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Kettu 工作台");
        let runtime = root.join("runtime");
        let target = Target::Live { zh: true };
        assert_eq!(
            target.bundled_command(&root).unwrap_err(),
            "missing_runtime"
        );
        std::fs::create_dir_all(&runtime).unwrap();
        let node = runtime.join("node.exe");
        std::fs::write(&node, []).unwrap();
        assert_eq!(
            target.bundled_command(&root).unwrap_err(),
            "missing_runtime"
        );
        let entry = runtime.join("desktop.cjs");
        std::fs::write(&entry, []).unwrap();
        let cmd = target.bundled_command(&root).unwrap();
        assert_eq!(cmd.get_program(), node);
        assert_eq!(cmd.get_current_dir(), Some(runtime.as_path()));
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                std::ffi::OsStr::new("--no-global-search-paths"),
                std::ffi::OsStr::new("--optimize-for-size"),
                std::ffi::OsStr::new("--expose-gc"),
                entry.as_os_str(),
            ]
        );
        assert_eq!(
            Target::Test.bundled_command(&root).unwrap_err(),
            "unsupported_op"
        );
    }

    #[test]
    fn a_broken_pipe_reports_once_and_a_normal_close_reports_nothing() {
        let (commands, requests) = bounded(1);
        let (responses, events) = bounded(2);
        fail(&requests, &responses, "read");
        fail(&requests, &responses, "write");
        assert!(commands.is_closed());
        assert!(matches!(events.try_recv(), Ok(Err("read"))));
        assert!(events.is_empty());
        let (commands, requests) = bounded(1);
        commands.close();
        fail(&requests, &responses, "eof");
        assert!(events.is_empty());
    }
}
