//! Pure-std managed subprocess runtime for OpenSSH and WSL channels:
//! - Long-lived bounded duplex I/O with Condvar backpressure (no busy loops).
//! - Event-driven cancellation (`CancelToken`) waking readers, writers, and one-shot runs.
//! - Windows Job Object (`KILL_ON_JOB_CLOSE`) and Unix process-group (`setpgid`) tree cleanup
//!   with guaranteed child reaping on `close()` and `Drop`.

mod managed;

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::desktop::ssh::vault::sanitize_ssh_raw_error;
use crate::transport::ssh::{
    MAX_STDERR_BYTES, MIN_STDERR_BYTES, STDERR_CHUNK_BYTES, STDOUT_CHUNK_BYTES, TailBuffer,
    build_std_ssh_command, clamp_exit_drain_ms, clamp_stderr_limit, format_spawn_error,
};

use super::argv::{
    DEFAULT_LAST_LINES, PreparedCommand, classify_ssh_problem, classify_wsl_problem,
    sanitize_channel_detail,
};
use super::{ChannelConfig, ChannelError, ExitSummary, RecvEvent, TransportKind, TransportProblem};

const MIN_IO_BUFFER_BYTES: usize = 16 * 1024;
const MAX_IO_BUFFER_BYTES: usize = 4 * 1024 * 1024;
const WRITE_CHUNK_BYTES: usize = 16 * 1024;
const PIPE_JOIN_GRACE: Duration = Duration::from_millis(250);

/// Cooperative cancellation token that wakes waiting readers, writers, and one-shot runs
/// immediately via registered callbacks (no polling loops).
#[derive(Clone, Default)]
pub struct CancelToken {
    inner: Arc<CancelInner>,
}

#[derive(Default)]
struct CancelInner {
    cancelled: AtomicBool,
    next_id: AtomicU64,
    listeners: Mutex<Vec<(u64, Box<dyn FnOnce() + Send>)>>,
}

pub(crate) struct CancelGuard {
    inner: Arc<CancelInner>,
    id: u64,
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        let mut listeners = lock_unpoisoned(&self.inner.listeners);
        listeners.retain(|(entry_id, _)| *entry_id != self.id);
    }
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::Acquire)
    }

    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::Release);
        let callbacks = {
            let mut listeners = lock_unpoisoned(&self.inner.listeners);
            std::mem::take(&mut *listeners)
        };
        for (_, cb) in callbacks {
            cb();
        }
    }

    pub(crate) fn on_cancel<F>(&self, cb: F) -> Option<CancelGuard>
    where
        F: FnOnce() + Send + 'static,
    {
        let mut listeners = lock_unpoisoned(&self.inner.listeners);
        if self.inner.cancelled.load(Ordering::Acquire) {
            drop(listeners);
            cb();
            return None;
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        listeners.push((id, Box::new(cb)));
        Some(CancelGuard {
            inner: Arc::clone(&self.inner),
            id,
        })
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Bounded tail buffer preserving UTF-16LE 2-byte alignment and UTF-8 code-point boundaries
/// when older bytes are evicted from `wsl.exe` output.
struct WslTailBuffer {
    bytes: VecDeque<u8>,
    limit: usize,
    dropped_bytes: usize,
    first_two: [u8; 2],
    first_len: u8,
    saw_nul: bool,
}

impl WslTailBuffer {
    fn new(limit: usize) -> Self {
        Self {
            bytes: VecDeque::with_capacity(limit.min(64 * 1024)),
            limit,
            dropped_bytes: 0,
            first_two: [0, 0],
            first_len: 0,
            saw_nul: false,
        }
    }

    fn push(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        for &b in data {
            if self.first_len < 2 {
                self.first_two[self.first_len as usize] = b;
                self.first_len += 1;
            } else {
                break;
            }
        }
        if !self.saw_nul && data.contains(&0) {
            self.saw_nul = true;
        }
        if self.limit == 0 {
            self.dropped_bytes = self.dropped_bytes.saturating_add(data.len());
            return;
        }
        if data.len() >= self.limit {
            let evicted = self.bytes.len().saturating_add(data.len() - self.limit);
            self.dropped_bytes = self.dropped_bytes.saturating_add(evicted);
            self.bytes.clear();
            self.bytes.extend(&data[data.len() - self.limit..]);
            return;
        }
        let overflow = self
            .bytes
            .len()
            .saturating_add(data.len())
            .saturating_sub(self.limit);
        if overflow > 0 {
            self.bytes.drain(..overflow);
            self.dropped_bytes = self.dropped_bytes.saturating_add(overflow);
        }
        self.bytes.extend(data);
    }

    fn to_decoded_string(&self) -> String {
        if self.bytes.is_empty() {
            return String::new();
        }
        let mut raw = Vec::with_capacity(self.bytes.len());
        let (front, back) = self.bytes.as_slices();
        raw.extend_from_slice(front);
        raw.extend_from_slice(back);

        let has_bom = self.first_len == 2 && self.first_two == [0xff, 0xfe];
        if has_bom || self.saw_nul {
            let start = (self.dropped_bytes & 1).min(raw.len());
            decode_utf16le(&raw[start..])
        } else {
            let mut start = 0usize;
            if self.dropped_bytes > 0 {
                while start < raw.len() && start < 3 && (raw[start] & 0b1100_0000) == 0b1000_0000 {
                    start += 1;
                }
            }
            let decoded = String::from_utf8_lossy(&raw[start..]);
            normalize_wsl_text(&decoded)
        }
    }
}

fn decode_utf16le(data: &[u8]) -> String {
    let mut units = Vec::with_capacity(data.len() / 2);
    for pair in data.chunks_exact(2) {
        units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    let decoded = String::from_utf16_lossy(&units);
    normalize_wsl_text(&decoded)
}

fn normalize_wsl_text(raw: &str) -> String {
    let stripped = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let mut out = String::with_capacity(stripped.len());
    let mut chars = stripped.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\0' => {}
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                out.push('\n');
            }
            other => out.push(other),
        }
    }
    out
}

enum OutputTail {
    Utf8(TailBuffer),
    Wsl(WslTailBuffer),
}

impl OutputTail {
    fn new(transport: TransportKind, limit: usize) -> Self {
        match transport {
            TransportKind::Ssh => Self::Utf8(TailBuffer::new(limit)),
            TransportKind::Wsl => Self::Wsl(WslTailBuffer::new(limit)),
        }
    }

    fn push(&mut self, data: &[u8]) {
        match self {
            Self::Utf8(buf) => buf.push(data),
            Self::Wsl(buf) => buf.push(data),
        }
    }

    fn to_string_lossy(&self) -> String {
        match self {
            Self::Utf8(buf) => buf.to_utf8_string(),
            Self::Wsl(buf) => buf.to_decoded_string(),
        }
    }
}

struct KillHandle {
    #[cfg(windows)]
    job: Option<crate::pty::windows_job::WindowsJobGroup>,
    #[cfg(unix)]
    pid: u32,
    #[cfg(unix)]
    reap_guard: Mutex<bool>,
}

impl KillHandle {
    fn terminate(&self) {
        #[cfg(windows)]
        if let Some(ref job) = self.job {
            let _ = job.terminate();
        }
        #[cfg(unix)]
        {
            let reaped = lock_unpoisoned(&self.reap_guard);
            if !*reaped
                && let Ok(pgid) = libc::pid_t::try_from(self.pid)
                && pgid > 0
            {
                // SAFETY: Child was placed in its own process group in pre_exec and has not
                // been reaped yet while `reap_guard` is false.
                unsafe {
                    let _ = libc::kill(-pgid, libc::SIGKILL);
                    let _ = libc::kill(pgid, libc::SIGKILL);
                }
            }
        }
    }

    fn mark_reaped(&self) {
        #[cfg(unix)]
        {
            *lock_unpoisoned(&self.reap_guard) = true;
        }
    }
}

struct SpawnedChild {
    pid: u32,
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    stderr: std::process::ChildStderr,
    kill: Arc<KillHandle>,
    early_status: Option<ExitStatus>,
}

fn format_transport_spawn_error(transport: TransportKind, error: &io::Error) -> String {
    match transport {
        TransportKind::Ssh => format_spawn_error(error),
        TransportKind::Wsl => match error.kind() {
            io::ErrorKind::NotFound => "ENOENT: WSL executable not found".to_owned(),
            io::ErrorKind::PermissionDenied => {
                "EACCES: Permission denied starting WSL executable".to_owned()
            }
            io::ErrorKind::InvalidInput => "EINVAL: Invalid WSL process parameters".to_owned(),
            kind => match error.raw_os_error() {
                Some(os_code) => {
                    format!("EIO: Failed to start WSL process ({kind:?}, os {os_code})")
                }
                None => format!("EIO: Failed to start WSL process ({kind:?})"),
            },
        },
    }
}

fn spawn_prepared_command(spec: &PreparedCommand) -> Result<SpawnedChild, ChannelError> {
    let mut cmd = build_std_ssh_command(&spec.command, &spec.args, spec.env.as_ref())
        .map_err(|_| ChannelError::InvalidRequest("invalid_spawn_params"))?;
    cmd.stdin(Stdio::piped());
    for (name, value) in &spec.env_overrides {
        cmd.env(name, value);
    }

    #[cfg(windows)]
    let job = {
        if spec.env.is_none() {
            cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
        }
        crate::pty::windows_job::WindowsJobGroup::create().map_err(|err| {
            ChannelError::SpawnFailed {
                transport: spec.transport,
                detail: format_transport_spawn_error(spec.transport, &err),
            }
        })?
    };

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setpgid(0, 0)` is async-signal-safe and isolates the child tree for cleanup.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    let mut child = cmd.spawn().map_err(|err| {
        let detail = format_transport_spawn_error(spec.transport, &err);
        if err.kind() == io::ErrorKind::NotFound {
            ChannelError::ExecutableMissing {
                transport: spec.transport,
                detail,
            }
        } else {
            ChannelError::SpawnFailed {
                transport: spec.transport,
                detail,
            }
        }
    })?;

    let pid = child.id();
    #[allow(unused_mut)]
    let mut early_status = None;

    #[cfg(windows)]
    let kill = {
        use std::os::windows::io::AsRawHandle;
        match job.assign_process(child.as_raw_handle()) {
            Ok(()) => Arc::new(KillHandle { job: Some(job) }),
            Err(err) => match child.try_wait() {
                Ok(Some(status)) => {
                    early_status = Some(status);
                    Arc::new(KillHandle { job: None })
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ChannelError::SpawnFailed {
                        transport: spec.transport,
                        detail: format_transport_spawn_error(spec.transport, &err),
                    });
                }
            },
        }
    };

    #[cfg(unix)]
    let kill = Arc::new(KillHandle {
        pid,
        reap_guard: Mutex::new(false),
    });

    #[cfg(not(any(windows, unix)))]
    let kill = Arc::new(KillHandle {});

    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        kill.terminate();
        if early_status.is_none() {
            let _ = child.kill();
            let _ = child.wait();
            kill.mark_reaped();
        }
        return Err(ChannelError::SpawnFailed {
            transport: spec.transport,
            detail: "EIO: Failed to attach standard pipes".to_owned(),
        });
    };

    Ok(SpawnedChild {
        pid,
        child,
        stdin,
        stdout,
        stderr,
        kill,
        early_status,
    })
}

fn classify_exit_summary(
    transport: TransportKind,
    code: Option<i32>,
    raw_stderr: &str,
) -> ExitSummary {
    let problem = match transport {
        TransportKind::Ssh => {
            if code == Some(255) || (code.is_none() && !raw_stderr.is_empty()) {
                classify_ssh_problem(raw_stderr).map(TransportProblem::Ssh)
            } else {
                None
            }
        }
        TransportKind::Wsl => {
            if code == Some(0) {
                None
            } else {
                classify_wsl_problem(raw_stderr).map(TransportProblem::Wsl)
            }
        }
    };
    let detail = sanitize_channel_detail(raw_stderr, DEFAULT_LAST_LINES);
    ExitSummary {
        code,
        problem,
        detail,
    }
}

// ---------------------------------------------------------------------------
// One-shot bounded bootstrap execution (no busy loops)
// ---------------------------------------------------------------------------

pub(crate) struct OneShotResult {
    pub(crate) code: Option<i32>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

struct OneShotState {
    exited: bool,
    exited_at: Option<Instant>,
    exit_code: Option<i32>,
    stdout_eof: bool,
    stderr_eof: bool,
    cancelled: bool,
    stdout: OutputTail,
    stderr: OutputTail,
}

pub(crate) fn run_one_shot(
    spec: &PreparedCommand,
    stdin_bytes: Vec<u8>,
    timeout: Duration,
    max_output_bytes: usize,
    exit_drain: Duration,
    cancel: Option<&CancelToken>,
) -> Result<OneShotResult, ChannelError> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(ChannelError::Cancelled);
    }

    let output_limit = max_output_bytes.clamp(MIN_STDERR_BYTES, MAX_IO_BUFFER_BYTES);
    let spawned = spawn_prepared_command(spec)?;
    let kill = Arc::clone(&spawned.kill);
    let early_status = spawned.early_status;
    let mut child = spawned.child;
    let mut stdin = spawned.stdin;
    let mut stdout = spawned.stdout;
    let mut stderr = spawned.stderr;

    let shared = Arc::new((
        Mutex::new(OneShotState {
            exited: early_status.is_some(),
            exited_at: early_status.map(|_| Instant::now()),
            exit_code: early_status.and_then(|s| s.code()),
            stdout_eof: false,
            stderr_eof: false,
            cancelled: false,
            stdout: OutputTail::new(spec.transport, output_limit),
            stderr: OutputTail::new(spec.transport, output_limit),
        }),
        Condvar::new(),
    ));

    let _cancel_guard = cancel.and_then(|token| {
        let shared_c = Arc::clone(&shared);
        let kill_c = Arc::clone(&kill);
        token.on_cancel(move || {
            kill_c.terminate();
            let mut guard = lock_unpoisoned(&shared_c.0);
            guard.cancelled = true;
            shared_c.1.notify_all();
        })
    });

    let stdin_handle = thread::Builder::new()
        .name("kettu-ssh-oneshot-in".to_owned())
        .spawn(move || {
            let _ = stdin.write_all(&stdin_bytes);
            drop(stdin);
        })
        .ok();

    let shared_out = Arc::clone(&shared);
    let stdout_handle = thread::Builder::new()
        .name("kettu-ssh-oneshot-out".to_owned())
        .spawn(move || {
            let mut buf = vec![0u8; STDOUT_CHUNK_BYTES];
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let mut guard = lock_unpoisoned(&shared_out.0);
                        guard.stdout.push(&buf[..n]);
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            let mut guard = lock_unpoisoned(&shared_out.0);
            guard.stdout_eof = true;
            shared_out.1.notify_all();
        })
        .ok();

    let shared_err = Arc::clone(&shared);
    let stderr_handle = thread::Builder::new()
        .name("kettu-ssh-oneshot-err".to_owned())
        .spawn(move || {
            let mut buf = vec![0u8; STDERR_CHUNK_BYTES];
            loop {
                match stderr.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let mut guard = lock_unpoisoned(&shared_err.0);
                        guard.stderr.push(&buf[..n]);
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            let mut guard = lock_unpoisoned(&shared_err.0);
            guard.stderr_eof = true;
            shared_err.1.notify_all();
        })
        .ok();

    let reaper_handle = if early_status.is_none() {
        let shared_wait = Arc::clone(&shared);
        let kill_wait = Arc::clone(&kill);
        match thread::Builder::new()
            .name("kettu-ssh-oneshot-wait".to_owned())
            .spawn(move || {
                let code = child.wait().ok().and_then(|status| status.code());
                kill_wait.mark_reaped();
                let mut guard = lock_unpoisoned(&shared_wait.0);
                guard.exited = true;
                guard.exited_at = Some(Instant::now());
                guard.exit_code = code;
                shared_wait.1.notify_all();
            }) {
            Ok(handle) => Some(handle),
            Err(_) => {
                kill.terminate();
                if let Some(handle) = stdin_handle {
                    let _ = handle.join();
                }
                return Err(ChannelError::SpawnFailed {
                    transport: spec.transport,
                    detail: "EIO: Failed to start process reaper thread".to_owned(),
                });
            }
        }
    } else {
        None
    };

    let deadline = Instant::now().checked_add(timeout);
    let mut timed_out = false;
    let mut cancelled = false;
    {
        let mut guard = lock_unpoisoned(&shared.0);
        loop {
            if guard.cancelled {
                cancelled = true;
                break;
            }
            if guard.exited && guard.stdout_eof && guard.stderr_eof {
                break;
            }
            let now = Instant::now();
            let drain_limit = guard.exited_at.and_then(|at| at.checked_add(exit_drain));
            if let Some(drain_at) = drain_limit
                && now >= drain_at
            {
                break;
            }
            let next_limit = match (deadline, drain_limit) {
                (Some(d), Some(e)) => Some(d.min(e)),
                (Some(d), None) => Some(d),
                (None, Some(e)) => Some(e),
                (None, None) => None,
            };
            match next_limit {
                Some(limit) => {
                    let Some(remaining) = limit.checked_duration_since(now) else {
                        if deadline.is_some_and(|d| now >= d) && !guard.exited {
                            timed_out = true;
                        }
                        break;
                    };
                    if remaining.is_zero() {
                        if deadline.is_some_and(|d| now >= d) && !guard.exited {
                            timed_out = true;
                        }
                        break;
                    }
                    let (next_guard, wait_res) = shared
                        .1
                        .wait_timeout(guard, remaining)
                        .unwrap_or_else(PoisonError::into_inner);
                    guard = next_guard;
                    if wait_res.timed_out()
                        && !guard.exited
                        && deadline.is_some_and(|d| Instant::now() >= d)
                    {
                        timed_out = true;
                        break;
                    }
                }
                None => {
                    guard = shared.1.wait(guard).unwrap_or_else(PoisonError::into_inner);
                }
            }
        }
    }

    if cancelled || timed_out {
        kill.terminate();
    }
    if let Some(handle) = reaper_handle {
        let _ = handle.join();
    }
    if let Some(handle) = stdin_handle {
        let _ = handle.join();
    }
    // Wait briefly for pipe reader threads after process exit/kill without hanging on leaked FDs.
    let join_deadline = Instant::now() + PIPE_JOIN_GRACE;
    {
        let mut guard = lock_unpoisoned(&shared.0);
        while !(guard.stdout_eof && guard.stderr_eof) {
            let Some(remaining) = join_deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if remaining.is_zero() {
                break;
            }
            let (next_guard, wait_res) = shared
                .1
                .wait_timeout(guard, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next_guard;
            if wait_res.timed_out() {
                break;
            }
        }
    }
    let (stdout_eof, stderr_eof, code, stdout_text, stderr_text) = {
        let guard = lock_unpoisoned(&shared.0);
        (
            guard.stdout_eof,
            guard.stderr_eof,
            guard.exit_code,
            guard.stdout.to_string_lossy(),
            guard.stderr.to_string_lossy(),
        )
    };
    if stdout_eof && let Some(handle) = stdout_handle {
        let _ = handle.join();
    }
    if stderr_eof && let Some(handle) = stderr_handle {
        let _ = handle.join();
    }

    if cancelled {
        return Err(ChannelError::Cancelled);
    }
    if timed_out {
        return Err(ChannelError::TimedOut {
            stage: "bootstrap",
            detail: sanitize_channel_detail(&stderr_text, DEFAULT_LAST_LINES),
        });
    }

    Ok(OneShotResult {
        code,
        stdout: stdout_text,
        stderr: stderr_text,
    })
}

// ---------------------------------------------------------------------------
// Long-lived bounded duplex subprocess (no busy loops, reaped on Drop)
// ---------------------------------------------------------------------------

struct DuplexState {
    stdout_queue: VecDeque<Vec<u8>>,
    stdout_queued_bytes: usize,
    stdout_eof: bool,

    stdin_queue: VecDeque<Vec<u8>>,
    stdin_queued_bytes: usize,
    stdin_eof_requested: bool,
    stdin_closed: bool,

    stderr_tail: OutputTail,
    stderr_eof: bool,

    exited: bool,
    exited_at: Option<Instant>,
    exit_code: Option<i32>,
    exit_summary: Option<ExitSummary>,

    cancelled: bool,
    closed: bool,
    shutdown: bool,
}

impl DuplexState {
    fn snapshot_exit_summary(&self, transport: TransportKind) -> ExitSummary {
        if let Some(ref summary) = self.exit_summary {
            return summary.clone();
        }
        let raw = self.stderr_tail.to_string_lossy();
        classify_exit_summary(transport, self.exit_code, &raw)
    }
}

struct DuplexInner {
    transport: TransportKind,
    state: Mutex<DuplexState>,
    notify_recv: Condvar,
    notify_stdout_space: Condvar,
    notify_stdin_work: Condvar,
    notify_stdin_space: Condvar,
    notify_exit: Condvar,
    kill: DuplexStop,
    max_read_buffer_bytes: usize,
    max_write_buffer_bytes: usize,
    close_grace: Duration,
    exit_drain: Duration,
}

enum DuplexStop {
    Child(Arc<KillHandle>),
    Managed {
        cancel: tokio::sync::Notify,
        input: tokio::sync::Notify,
        space: tokio::sync::Notify,
    },
}

impl DuplexStop {
    fn terminate(&self) {
        match self {
            Self::Child(handle) => handle.terminate(),
            Self::Managed { cancel, .. } => cancel.notify_one(),
        }
    }

    fn mark_reaped(&self) {
        if let Self::Child(handle) = self {
            handle.mark_reaped();
        }
    }
}

impl DuplexInner {
    fn wake_all(&self) {
        self.notify_recv.notify_all();
        self.notify_stdout_space.notify_all();
        self.notify_stdin_work.notify_all();
        self.notify_stdin_space.notify_all();
        self.notify_exit.notify_all();
        if let DuplexStop::Managed { input, space, .. } = &self.kill {
            input.notify_one();
            space.notify_one();
        }
    }

    fn mark_cancelled(&self) {
        {
            let mut state = lock_unpoisoned(&self.state);
            state.cancelled = true;
            state.stdin_eof_requested = true;
            state.stdin_queue.clear();
            state.stdin_queued_bytes = 0;
        }
        self.kill.terminate();
        self.wake_all();
    }
}

struct DuplexThreads {
    stdin: Option<JoinHandle<()>>,
    stdout: Option<JoinHandle<()>>,
    stderr: Option<JoinHandle<()>>,
    reaper: Option<JoinHandle<()>>,
}

pub(crate) struct DuplexProcess {
    pid: u32,
    inner: Arc<DuplexInner>,
    threads: Mutex<DuplexThreads>,
    _cancel_guard: Option<CancelGuard>,
}

impl DuplexInner {
    fn new(
        transport: TransportKind,
        config: &ChannelConfig,
        kill: DuplexStop,
        early_status: Option<ExitStatus>,
    ) -> Arc<Self> {
        let max_read = config
            .max_read_buffer_bytes
            .clamp(MIN_IO_BUFFER_BYTES, MAX_IO_BUFFER_BYTES);
        let max_write = config
            .max_write_buffer_bytes
            .clamp(MIN_IO_BUFFER_BYTES, MAX_IO_BUFFER_BYTES);
        let max_stderr = clamp_stderr_limit(Some(
            u32::try_from(config.max_stderr_bytes.min(MAX_STDERR_BYTES))
                .unwrap_or(MAX_STDERR_BYTES as u32),
        ));
        let exit_drain = Duration::from_millis(clamp_exit_drain_ms(Some(
            u32::try_from(config.exit_drain.as_millis().min(u128::from(u32::MAX)))
                .unwrap_or(u32::MAX),
        )));

        Arc::new(DuplexInner {
            transport,
            state: Mutex::new(DuplexState {
                stdout_queue: VecDeque::new(),
                stdout_queued_bytes: 0,
                stdout_eof: false,
                stdin_queue: VecDeque::new(),
                stdin_queued_bytes: 0,
                stdin_eof_requested: false,
                stdin_closed: false,
                stderr_tail: OutputTail::new(transport, max_stderr),
                stderr_eof: false,
                exited: early_status.is_some(),
                exited_at: early_status.map(|_| Instant::now()),
                exit_code: early_status.and_then(|s| s.code()),
                exit_summary: None,
                cancelled: false,
                closed: false,
                shutdown: false,
            }),
            notify_recv: Condvar::new(),
            notify_stdout_space: Condvar::new(),
            notify_stdin_work: Condvar::new(),
            notify_stdin_space: Condvar::new(),
            notify_exit: Condvar::new(),
            kill,
            max_read_buffer_bytes: max_read,
            max_write_buffer_bytes: max_write,
            close_grace: config.close_grace,
            exit_drain,
        })
    }

    fn cancel_guard(self: &Arc<Self>, cancel: Option<&CancelToken>) -> Option<CancelGuard> {
        cancel.and_then(|token| {
            let weak = Arc::downgrade(self);
            token.on_cancel(move || {
                if let Some(strong) = weak.upgrade() {
                    strong.mark_cancelled();
                }
            })
        })
    }
}

impl DuplexProcess {
    pub(crate) fn spawn(
        spec: &PreparedCommand,
        config: &ChannelConfig,
        cancel: Option<&CancelToken>,
    ) -> Result<Self, ChannelError> {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return Err(ChannelError::Cancelled);
        }
        let spawned = spawn_prepared_command(spec)?;
        let pid = spawned.pid;
        let early_status = spawned.early_status;
        let mut child = spawned.child;
        let stdin = spawned.stdin;
        let stdout = spawned.stdout;
        let stderr = spawned.stderr;
        let inner = DuplexInner::new(
            spec.transport,
            config,
            DuplexStop::Child(spawned.kill),
            early_status,
        );
        let cancel_guard = inner.cancel_guard(cancel);

        let stdin_inner = Arc::clone(&inner);
        let stdin_handle = match thread::Builder::new()
            .name("kettu-ssh-duplex-in".to_owned())
            .spawn(move || run_stdin_writer(stdin, stdin_inner))
        {
            Ok(handle) => handle,
            Err(_) => {
                inner.mark_cancelled();
                if early_status.is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                    inner.kill.mark_reaped();
                }
                return Err(ChannelError::SpawnFailed {
                    transport: spec.transport,
                    detail: "EIO: Failed to start duplex writer thread".to_owned(),
                });
            }
        };

        let stdout_inner = Arc::clone(&inner);
        let stdout_handle = match thread::Builder::new()
            .name("kettu-ssh-duplex-out".to_owned())
            .spawn(move || run_stdout_reader(stdout, stdout_inner))
        {
            Ok(handle) => handle,
            Err(_) => {
                inner.mark_cancelled();
                if early_status.is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                    inner.kill.mark_reaped();
                }
                let _ = stdin_handle.join();
                return Err(ChannelError::SpawnFailed {
                    transport: spec.transport,
                    detail: "EIO: Failed to start duplex reader thread".to_owned(),
                });
            }
        };

        let stderr_inner = Arc::clone(&inner);
        let stderr_handle = match thread::Builder::new()
            .name("kettu-ssh-duplex-err".to_owned())
            .spawn(move || run_stderr_reader(stderr, stderr_inner))
        {
            Ok(handle) => handle,
            Err(_) => {
                inner.mark_cancelled();
                if early_status.is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                    inner.kill.mark_reaped();
                }
                let _ = stdin_handle.join();
                let _ = stdout_handle.join();
                return Err(ChannelError::SpawnFailed {
                    transport: spec.transport,
                    detail: "EIO: Failed to start duplex diagnostics thread".to_owned(),
                });
            }
        };

        let reaper_inner = Arc::clone(&inner);
        let reaper_handle = match thread::Builder::new()
            .name("kettu-ssh-duplex-reap".to_owned())
            .spawn(move || run_reaper(child, early_status, reaper_inner))
        {
            Ok(handle) => handle,
            Err(_) => {
                inner.mark_cancelled();
                let _ = stdin_handle.join();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(ChannelError::SpawnFailed {
                    transport: spec.transport,
                    detail: "EIO: Failed to start duplex reaper thread".to_owned(),
                });
            }
        };

        Ok(Self {
            pid,
            inner,
            threads: Mutex::new(DuplexThreads {
                stdin: Some(stdin_handle),
                stdout: Some(stdout_handle),
                stderr: Some(stderr_handle),
                reaper: Some(reaper_handle),
            }),
            _cancel_guard: cancel_guard,
        })
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn send(&self, bytes: &[u8], timeout: Duration) -> Result<(), ChannelError> {
        let deadline = Instant::now().checked_add(timeout);
        if bytes.is_empty() {
            let state = lock_unpoisoned(&self.inner.state);
            if state.cancelled {
                return Err(ChannelError::Cancelled);
            }
            if state.closed {
                return Err(ChannelError::Closed);
            }
            if state.stdin_eof_requested || state.stdin_closed || state.exited {
                return Err(ChannelError::BrokenPipe);
            }
            return Ok(());
        }

        let chunk_cap = WRITE_CHUNK_BYTES.min(self.inner.max_write_buffer_bytes);
        for slice in bytes.chunks(chunk_cap) {
            let mut state = lock_unpoisoned(&self.inner.state);
            loop {
                if state.cancelled {
                    return Err(ChannelError::Cancelled);
                }
                if state.closed {
                    return Err(ChannelError::Closed);
                }
                if state.stdin_eof_requested || state.stdin_closed || state.exited {
                    return Err(ChannelError::BrokenPipe);
                }
                if state.stdin_queued_bytes.saturating_add(slice.len())
                    <= self.inner.max_write_buffer_bytes
                {
                    state.stdin_queue.push_back(slice.to_vec());
                    state.stdin_queued_bytes += slice.len();
                    self.inner.notify_stdin_work.notify_one();
                    if let DuplexStop::Managed { input, .. } = &self.inner.kill {
                        input.notify_one();
                    }
                    break;
                }
                match deadline {
                    Some(limit) => {
                        let Some(remaining) = limit.checked_duration_since(Instant::now()) else {
                            return Err(ChannelError::TimedOut {
                                stage: "write",
                                detail: "Timed out waiting for duplex write buffer".to_owned(),
                            });
                        };
                        if remaining.is_zero() {
                            return Err(ChannelError::TimedOut {
                                stage: "write",
                                detail: "Timed out waiting for duplex write buffer".to_owned(),
                            });
                        }
                        let (next_state, wait_res) = self
                            .inner
                            .notify_stdin_space
                            .wait_timeout(state, remaining)
                            .unwrap_or_else(PoisonError::into_inner);
                        state = next_state;
                        if wait_res.timed_out()
                            && state.stdin_queued_bytes.saturating_add(slice.len())
                                > self.inner.max_write_buffer_bytes
                        {
                            return Err(ChannelError::TimedOut {
                                stage: "write",
                                detail: "Timed out waiting for duplex write buffer".to_owned(),
                            });
                        }
                    }
                    None => {
                        state = self
                            .inner
                            .notify_stdin_space
                            .wait(state)
                            .unwrap_or_else(PoisonError::into_inner);
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn end_stdin(&self) {
        let mut state = lock_unpoisoned(&self.inner.state);
        state.stdin_eof_requested = true;
        self.inner.notify_stdin_work.notify_all();
        if let DuplexStop::Managed { input, .. } = &self.inner.kill {
            input.notify_one();
        }
        self.inner.notify_stdin_space.notify_all();
    }

    pub(crate) fn recv(&self, timeout: Duration) -> Result<RecvEvent, ChannelError> {
        let deadline = Instant::now().checked_add(timeout);
        let mut state = lock_unpoisoned(&self.inner.state);
        loop {
            // Deliver every queued stdout chunk strictly before reporting EOF.
            if let Some(chunk) = state.stdout_queue.pop_front() {
                state.stdout_queued_bytes = state.stdout_queued_bytes.saturating_sub(chunk.len());
                self.inner.notify_stdout_space.notify_one();
                if let DuplexStop::Managed { space, .. } = &self.inner.kill {
                    space.notify_one();
                }
                return Ok(RecvEvent::Data(chunk));
            }
            if state.cancelled {
                return Err(ChannelError::Cancelled);
            }
            if state.stdout_eof {
                if state.exit_summary.is_some() {
                    return Ok(RecvEvent::Eof(
                        state.snapshot_exit_summary(self.inner.transport),
                    ));
                }
                // Wait briefly for reaper to attach final exit code and stderr tail.
                let wait_until = match (deadline, Instant::now().checked_add(self.inner.exit_drain))
                {
                    (Some(a), Some(b)) => a.min(b),
                    (Some(a), None) => a,
                    (None, Some(b)) => b,
                    (None, None) => Instant::now(),
                };
                let Some(remaining) = wait_until.checked_duration_since(Instant::now()) else {
                    return Ok(RecvEvent::Eof(
                        state.snapshot_exit_summary(self.inner.transport),
                    ));
                };
                if remaining.is_zero() {
                    return Ok(RecvEvent::Eof(
                        state.snapshot_exit_summary(self.inner.transport),
                    ));
                }
                let (next_state, wait_res) = self
                    .inner
                    .notify_recv
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(PoisonError::into_inner);
                state = next_state;
                if wait_res.timed_out() && state.stdout_queue.is_empty() {
                    return Ok(RecvEvent::Eof(
                        state.snapshot_exit_summary(self.inner.transport),
                    ));
                }
                continue;
            }
            if state.exited {
                let drain_limit = state
                    .exited_at
                    .and_then(|at| at.checked_add(self.inner.exit_drain));
                let now = Instant::now();
                if drain_limit.is_some_and(|limit| now >= limit) {
                    state.stdout_eof = true;
                    return Ok(RecvEvent::Eof(
                        state.snapshot_exit_summary(self.inner.transport),
                    ));
                }
                let next_limit = match (deadline, drain_limit) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                if let Some(limit) = next_limit {
                    let Some(remaining) = limit.checked_duration_since(now) else {
                        if drain_limit.is_some_and(|d| now >= d) {
                            state.stdout_eof = true;
                            return Ok(RecvEvent::Eof(
                                state.snapshot_exit_summary(self.inner.transport),
                            ));
                        }
                        return Ok(RecvEvent::Timeout);
                    };
                    if remaining.is_zero() {
                        return Ok(RecvEvent::Timeout);
                    }
                    let (next_state, _) = self
                        .inner
                        .notify_recv
                        .wait_timeout(state, remaining)
                        .unwrap_or_else(PoisonError::into_inner);
                    state = next_state;
                    continue;
                }
            }

            if timeout.is_zero() {
                return Ok(RecvEvent::Timeout);
            }
            match deadline {
                Some(limit) => {
                    let Some(remaining) = limit.checked_duration_since(Instant::now()) else {
                        return Ok(RecvEvent::Timeout);
                    };
                    if remaining.is_zero() {
                        return Ok(RecvEvent::Timeout);
                    }
                    let (next_state, wait_res) = self
                        .inner
                        .notify_recv
                        .wait_timeout(state, remaining)
                        .unwrap_or_else(PoisonError::into_inner);
                    state = next_state;
                    if wait_res.timed_out()
                        && state.stdout_queue.is_empty()
                        && !state.stdout_eof
                        && !state.cancelled
                    {
                        return Ok(RecvEvent::Timeout);
                    }
                }
                None => {
                    state = self
                        .inner
                        .notify_recv
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
        }
    }

    pub(crate) fn stderr_tail(&self) -> String {
        let state = lock_unpoisoned(&self.inner.state);
        sanitize_ssh_raw_error(&state.stderr_tail.to_string_lossy())
    }

    pub(crate) fn try_exit_summary(&self) -> Option<ExitSummary> {
        let state = lock_unpoisoned(&self.inner.state);
        state.exit_summary.clone()
    }

    pub(crate) fn cancel(&self) {
        self.inner.mark_cancelled();
    }

    pub(crate) fn close(&self, graceful: bool) -> ExitSummary {
        {
            let mut state = lock_unpoisoned(&self.inner.state);
            state.closed = true;
            state.stdin_eof_requested = true;
            if !graceful {
                state.shutdown = true;
                state.stdout_queue.clear();
                state.stdout_queued_bytes = 0;
                state.stdin_queue.clear();
                state.stdin_queued_bytes = 0;
            }
        }
        self.inner.wake_all();

        if graceful && !self.inner.close_grace.is_zero() {
            let grace_deadline = Instant::now() + self.inner.close_grace;
            let mut state = lock_unpoisoned(&self.inner.state);
            while !state.exited {
                let Some(remaining) = grace_deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                if remaining.is_zero() {
                    break;
                }
                let (next_state, wait_res) = self
                    .inner
                    .notify_exit
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(PoisonError::into_inner);
                state = next_state;
                if wait_res.timed_out() {
                    break;
                }
            }
        }

        // Force-terminate if the child did not exit within grace, then wake any blocked threads.
        let needs_kill = {
            let mut state = lock_unpoisoned(&self.inner.state);
            state.shutdown = true;
            state.stdout_queue.clear();
            state.stdout_queued_bytes = 0;
            state.stdin_queue.clear();
            state.stdin_queued_bytes = 0;
            !state.exited
        };
        if needs_kill {
            self.inner.kill.terminate();
        }
        self.inner.wake_all();

        let (reaper, stdin_thread, stdout_thread, stderr_thread) = {
            let mut threads = lock_unpoisoned(&self.threads);
            (
                threads.reaper.take(),
                threads.stdin.take(),
                threads.stdout.take(),
                threads.stderr.take(),
            )
        };
        if let Some(handle) = reaper {
            let _ = handle.join();
        }
        if let Some(handle) = stdin_thread {
            let _ = handle.join();
        }

        // Wait briefly for stdout/stderr readers so normal closes never leave background threads.
        let join_deadline = Instant::now() + PIPE_JOIN_GRACE;
        let (stdout_eof, stderr_eof) = {
            let mut state = lock_unpoisoned(&self.inner.state);
            while !(state.stdout_eof && state.stderr_eof) {
                let Some(remaining) = join_deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                if remaining.is_zero() {
                    break;
                }
                let (next_state, wait_res) = self
                    .inner
                    .notify_exit
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(PoisonError::into_inner);
                state = next_state;
                if wait_res.timed_out() {
                    break;
                }
            }
            (state.stdout_eof, state.stderr_eof)
        };
        if stdout_eof && let Some(handle) = stdout_thread {
            let _ = handle.join();
        }
        if stderr_eof && let Some(handle) = stderr_thread {
            let _ = handle.join();
        }

        let state = lock_unpoisoned(&self.inner.state);
        state.snapshot_exit_summary(self.inner.transport)
    }
}

impl Drop for DuplexProcess {
    fn drop(&mut self) {
        let _ = self.close(false);
    }
}

fn run_stdin_writer(mut stdin: ChildStdin, inner: Arc<DuplexInner>) {
    loop {
        let chunk = {
            let mut state = lock_unpoisoned(&inner.state);
            loop {
                if state.shutdown || state.cancelled {
                    state.stdin_closed = true;
                    inner.notify_stdin_space.notify_all();
                    return;
                }
                if let Some(next) = state.stdin_queue.pop_front() {
                    state.stdin_queued_bytes = state.stdin_queued_bytes.saturating_sub(next.len());
                    inner.notify_stdin_space.notify_all();
                    break Some(next);
                }
                if state.stdin_eof_requested || state.exited {
                    state.stdin_closed = true;
                    inner.notify_stdin_space.notify_all();
                    break None;
                }
                state = inner
                    .notify_stdin_work
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };

        let Some(bytes) = chunk else {
            break;
        };

        let mut offset = 0usize;
        while offset < bytes.len() {
            match stdin.write(&bytes[offset..]) {
                Ok(0) => {
                    let mut state = lock_unpoisoned(&inner.state);
                    state.stdin_closed = true;
                    inner.notify_stdin_space.notify_all();
                    return;
                }
                Ok(n) => offset += n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    let mut state = lock_unpoisoned(&inner.state);
                    state.stdin_closed = true;
                    inner.notify_stdin_space.notify_all();
                    return;
                }
            }
        }
    }
    drop(stdin);
}

fn run_stdout_reader(mut stdout: ChildStdout, inner: Arc<DuplexInner>) {
    let mut buf = vec![0u8; STDOUT_CHUNK_BYTES];
    loop {
        match stdout.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let chunk = buf[..n].to_vec();
                let mut state = lock_unpoisoned(&inner.state);
                while !state.shutdown
                    && !state.cancelled
                    && state.stdout_queued_bytes >= inner.max_read_buffer_bytes
                {
                    state = inner
                        .notify_stdout_space
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                if state.shutdown || state.cancelled {
                    break;
                }
                state.stdout_queued_bytes = state.stdout_queued_bytes.saturating_add(chunk.len());
                state.stdout_queue.push_back(chunk);
                inner.notify_recv.notify_one();
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let mut state = lock_unpoisoned(&inner.state);
    state.stdout_eof = true;
    inner.notify_recv.notify_all();
    inner.notify_exit.notify_all();
}

fn run_stderr_reader(mut stderr: std::process::ChildStderr, inner: Arc<DuplexInner>) {
    let mut buf = vec![0u8; STDERR_CHUNK_BYTES];
    loop {
        match stderr.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let mut state = lock_unpoisoned(&inner.state);
                state.stderr_tail.push(&buf[..n]);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let mut state = lock_unpoisoned(&inner.state);
    state.stderr_eof = true;
    inner.notify_exit.notify_all();
}

fn run_reaper(mut child: Child, early_status: Option<ExitStatus>, inner: Arc<DuplexInner>) {
    let code = match early_status {
        Some(status) => status.code(),
        None => {
            let status = child.wait().ok();
            inner.kill.mark_reaped();
            status.and_then(|s| s.code())
        }
    };

    let drain_deadline = {
        let mut state = lock_unpoisoned(&inner.state);
        state.exited = true;
        state.exited_at = Some(Instant::now());
        state.exit_code = code;
        inner.notify_recv.notify_all();
        inner.notify_stdin_work.notify_all();
        inner.notify_stdin_space.notify_all();
        inner.notify_exit.notify_all();
        if state.cancelled || state.shutdown {
            None
        } else {
            Instant::now().checked_add(inner.exit_drain)
        }
    };

    // Wait up to `exit_drain` for trailing stderr diagnostics unless forcefully cancelled/shut down.
    if let Some(limit) = drain_deadline {
        let mut state = lock_unpoisoned(&inner.state);
        while !state.stderr_eof && !state.cancelled && !state.shutdown {
            let Some(remaining) = limit.checked_duration_since(Instant::now()) else {
                break;
            };
            if remaining.is_zero() {
                break;
            }
            let (next_state, wait_res) = inner
                .notify_exit
                .wait_timeout(state, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            state = next_state;
            if wait_res.timed_out() {
                break;
            }
        }
    }

    let mut state = lock_unpoisoned(&inner.state);
    let raw_stderr = state.stderr_tail.to_string_lossy();
    state.exit_summary = Some(classify_exit_summary(inner.transport, code, &raw_stderr));
    inner.notify_recv.notify_all();
    inner.notify_exit.notify_all();
}
