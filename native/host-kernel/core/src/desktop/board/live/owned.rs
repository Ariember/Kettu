//! Broker-owned live background process runner with bounded output capture and
//! process-tree isolation.
//!
//! Never spawns through a shell, never trusts persisted PIDs, and never signals
//! arbitrary PIDs: termination always operates on an in-memory owned OS handle
//! (`WindowsJobGroup` on Windows, or an unreaped `setpgid(0, 0)` child group on
//! Unix).

use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::desktop::board::{self, TaskLogSlice};

/// Default per-process ring buffer cap (256 KiB) for captured stdout + stderr.
pub const DEFAULT_OWNED_OUTPUT_LIMIT: usize = 256 * 1024;

const MIN_OUTPUT_LIMIT: usize = 4 * 1024;
const MAX_OUTPUT_LIMIT: usize = 2 * 1024 * 1024;
const READ_CHUNK_BYTES: usize = 4 * 1024;
const MAX_ARGS_COUNT: usize = 256;
const MAX_ARG_BYTES: usize = 16 * 1024;
const SUPERVISOR_POLL_INTERVAL: Duration = Duration::from_millis(25);
#[cfg(unix)]
const UNIX_TERM_GRACE: Duration = Duration::from_millis(300);

/// Direct command launch specification for a broker-owned background task.
#[derive(Clone, Debug)]
pub struct OwnedCommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub max_output_bytes: usize,
}

impl OwnedCommandSpec {
    pub fn new(program: PathBuf, args: Vec<String>, cwd: PathBuf) -> Self {
        Self {
            program,
            args,
            cwd,
            env: Vec::new(),
            max_output_bytes: DEFAULT_OWNED_OUTPUT_LIMIT,
        }
    }
}

/// Snapshot of captured combined stdout/stderr for a broker-owned process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedOutputSnapshot {
    pub text: String,
    pub truncated: bool,
    pub total_written: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnedProcessExit {
    Completed { code: i32 },
    Failed { code: Option<i32> },
    Stopped,
}

impl OwnedProcessExit {
    pub fn status_str(&self) -> &'static str {
        match self {
            Self::Completed { .. } => "completed",
            Self::Failed { .. } => "failed",
            Self::Stopped => "stopped",
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::Completed { code } => format!("Command exited with code {code}."),
            Self::Failed { code: Some(code) } => format!("Command exited with code {code}."),
            Self::Failed { code: None } => {
                "Command was terminated by signal or canceled.".to_owned()
            }
            Self::Stopped => "Stopped by user".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnedProcessState {
    Running,
    Exited {
        exit: OwnedProcessExit,
        ended_at: u64,
    },
}

struct OutputRing {
    bytes: Vec<u8>,
    limit: usize,
    total_written: u64,
    truncated: bool,
}

impl OutputRing {
    fn new(limit: usize) -> Self {
        let clamped = limit.clamp(MIN_OUTPUT_LIMIT, MAX_OUTPUT_LIMIT);
        Self {
            bytes: Vec::new(),
            limit: clamped,
            total_written: 0,
            truncated: false,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        self.total_written = self.total_written.saturating_add(chunk.len() as u64);
        if chunk.len() >= self.limit {
            self.bytes.clear();
            self.bytes
                .extend_from_slice(&chunk[chunk.len() - self.limit..]);
            self.truncated = true;
            return;
        }
        let next_len = self.bytes.len().saturating_add(chunk.len());
        if next_len > self.limit {
            let overflow = next_len - self.limit;
            self.bytes.drain(0..overflow);
            self.truncated = true;
        }
        self.bytes.extend_from_slice(chunk);
    }

    fn snapshot(&self) -> OwnedOutputSnapshot {
        // Trim any leading partial UTF-8 continuation bytes after ring eviction.
        let mut trim = 0usize;
        if self.truncated {
            while trim < self.bytes.len() && trim < 3 && (self.bytes[trim] & 0xc0) == 0x80 {
                trim += 1;
            }
        }
        let text = String::from_utf8_lossy(&self.bytes[trim..]).into_owned();
        OwnedOutputSnapshot {
            text,
            truncated: self.truncated,
            total_written: self.total_written,
        }
    }
}

struct SharedState {
    output: Mutex<OutputRing>,
    lifecycle: Mutex<OwnedProcessState>,
    stop_signal: Condvar,
    cancel_flag: Arc<AtomicBool>,
}

impl SharedState {
    fn lock_output(&self) -> MutexGuard<'_, OutputRing> {
        self.output.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_lifecycle(&self) -> MutexGuard<'_, OwnedProcessState> {
        self.lifecycle.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A live broker-owned background process with bounded stdout/stderr capture
/// and safe process-tree cancellation coupled to a shared `AtomicBool` flag.
pub struct OwnedProcess {
    shared: Arc<SharedState>,
    supervisor: Option<JoinHandle<()>>,
    stdout_reader: Option<JoinHandle<()>>,
    stderr_reader: Option<JoinHandle<()>>,
}

impl OwnedProcess {
    /// Validates `spec`, spawns the executable directly without a shell, isolates
    /// its process tree, and starts bounded output capture + exit/cancel supervision.
    pub fn spawn(
        spec: &OwnedCommandSpec,
        on_change: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, &'static str> {
        validate_command_spec(spec, cfg!(windows))?;

        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }

        #[cfg(windows)]
        let job = {
            use std::os::windows::process::CommandExt;
            cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
            crate::pty::windows_job::WindowsJobGroup::create().map_err(|_| "spawn_failed")?
        };

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: `setpgid(0, 0)` is async-signal-safe and isolates the child
            // into its own process group so tree termination is race-free while unreaped.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setpgid(0, 0) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }

        let mut child = cmd.spawn().map_err(|_| "spawn_failed")?;

        #[cfg(windows)]
        let (job, immediate_exit) = {
            use std::os::windows::io::AsRawHandle;
            match job.assign_process(child.as_raw_handle()) {
                Ok(()) => (Some(job), None),
                Err(_) => match child.try_wait() {
                    Ok(Some(status)) => (None, Some(status)),
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err("spawn_failed");
                    }
                },
            }
        };

        #[cfg(not(windows))]
        let immediate_exit: Option<ExitStatus> = None;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(SharedState {
            output: Mutex::new(OutputRing::new(spec.max_output_bytes)),
            lifecycle: Mutex::new(OwnedProcessState::Running),
            stop_signal: Condvar::new(),
            cancel_flag,
        });

        let stdout_reader = stdout.and_then(|pipe| {
            spawn_pipe_reader(
                "kettu-board-stdout",
                pipe,
                Arc::clone(&shared),
                on_change.clone(),
            )
        });

        let stderr_reader = stderr.and_then(|pipe| {
            spawn_pipe_reader(
                "kettu-board-stderr",
                pipe,
                Arc::clone(&shared),
                on_change.clone(),
            )
        });

        let sup_shared = Arc::clone(&shared);
        let sup_notify = on_change;
        let supervisor = match thread::Builder::new()
            .name("kettu-board-proc".to_owned())
            .spawn(move || {
                supervise_child(
                    child,
                    #[cfg(windows)]
                    job,
                    immediate_exit,
                    sup_shared,
                    sup_notify,
                );
            }) {
            Ok(handle) => handle,
            Err(_) => {
                // `child` and `job` were moved into the failed closure and dropped;
                // join any reader threads that started before returning.
                if let Some(h) = stdout_reader {
                    let _ = h.join();
                }
                if let Some(h) = stderr_reader {
                    let _ = h.join();
                }
                return Err("spawn_failed");
            }
        };

        Ok(Self {
            shared,
            supervisor: Some(supervisor),
            stdout_reader,
            stderr_reader,
        })
    }

    /// Returns the shared cancellation flag that integrates directly with
    /// `broker/board.rs::TaskStopControl::CancelFlag`.
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shared.cancel_flag)
    }

    /// Signals immediate cancellation of this owned process tree and wakes the
    /// supervisor thread. Idempotent and safe even if already exited.
    pub fn request_stop(&self) {
        self.shared.cancel_flag.store(true, Ordering::Release);
        let _guard = self.shared.lock_lifecycle();
        self.shared.stop_signal.notify_all();
    }

    /// Requests cancellation and waits (up to `timeout`) for the process tree
    /// to terminate and reap.
    pub fn stop_and_wait(&self, timeout: Duration) -> OwnedProcessState {
        self.request_stop();
        let deadline = Instant::now() + timeout;
        let mut guard = self.shared.lock_lifecycle();
        while matches!(*guard, OwnedProcessState::Running) {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if remaining.is_zero() {
                break;
            }
            let (next_guard, res) = self
                .shared
                .stop_signal
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next_guard;
            if res.timed_out() {
                break;
            }
        }
        guard.clone()
    }

    pub fn state(&self) -> OwnedProcessState {
        self.shared.lock_lifecycle().clone()
    }

    pub fn is_running(&self) -> bool {
        matches!(*self.shared.lock_lifecycle(), OwnedProcessState::Running)
    }

    pub fn output_snapshot(&self) -> OwnedOutputSnapshot {
        self.shared.lock_output().snapshot()
    }

    pub fn total_output_bytes(&self) -> u64 {
        self.shared.lock_output().total_written
    }

    pub fn slice_log(&self, before_offset: Option<u64>, max_bytes: usize) -> TaskLogSlice {
        let snap = self.output_snapshot();
        board::slice_text_as_task_log(&snap.text, before_offset, max_bytes, snap.truncated)
    }
}

impl Drop for OwnedProcess {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(handle) = self.supervisor.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stdout_reader.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_reader.take() {
            let _ = handle.join();
        }
    }
}

fn spawn_pipe_reader<R: Read + Send + 'static>(
    name: &str,
    pipe: R,
    shared: Arc<SharedState>,
    on_change: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Option<JoinHandle<()>> {
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || drain_pipe(pipe, shared, on_change))
        .ok()
}

fn drain_pipe<R: Read>(
    mut reader: R,
    shared: Arc<SharedState>,
    on_change: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let mut buf = [0u8; READ_CHUNK_BYTES];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                shared.lock_output().push(&buf[..n]);
                if let Some(ref notify) = on_change {
                    notify();
                }
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn supervise_child(
    mut child: Child,
    #[cfg(windows)] job: Option<crate::pty::windows_job::WindowsJobGroup>,
    immediate_exit: Option<ExitStatus>,
    shared: Arc<SharedState>,
    on_change: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let mut reaped = immediate_exit.is_some();
    let exit = if let Some(status) = immediate_exit {
        classify_exit_status(status)
    } else {
        loop {
            if shared.cancel_flag.load(Ordering::Acquire) {
                terminate_owned_tree(
                    &mut child,
                    #[cfg(windows)]
                    job.as_ref(),
                    &mut reaped,
                );
                break OwnedProcessExit::Stopped;
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    reaped = true;
                    #[cfg(windows)]
                    if let Some(ref j) = job {
                        let _ = j.terminate();
                    }
                    break if shared.cancel_flag.load(Ordering::Acquire) {
                        OwnedProcessExit::Stopped
                    } else {
                        classify_exit_status(status)
                    };
                }
                Ok(None) => {
                    let guard = shared.lock_lifecycle();
                    let _ = shared
                        .stop_signal
                        .wait_timeout(guard, SUPERVISOR_POLL_INTERVAL);
                }
                Err(_) => {
                    terminate_owned_tree(
                        &mut child,
                        #[cfg(windows)]
                        job.as_ref(),
                        &mut reaped,
                    );
                    break OwnedProcessExit::Failed { code: None };
                }
            }
        }
    };

    if !reaped {
        let _ = child.wait();
    }

    let ended_at = current_epoch_ms();
    {
        let mut guard = shared.lock_lifecycle();
        *guard = OwnedProcessState::Exited { exit, ended_at };
        shared.stop_signal.notify_all();
    }
    if let Some(ref notify) = on_change {
        notify();
    }
}

fn terminate_owned_tree(
    child: &mut Child,
    #[cfg(windows)] job: Option<&crate::pty::windows_job::WindowsJobGroup>,
    reaped: &mut bool,
) {
    #[cfg(windows)]
    if let Some(j) = job {
        let _ = j.terminate();
    }

    #[cfg(unix)]
    if !*reaped {
        let pid = child.id();
        if let Ok(pgid) = i32::try_from(pid)
            && pgid > 1
        {
            // SAFETY: Child was placed into its own process group (`pgid == pid`)
            // in `pre_exec` and has not been reaped yet, so `pgid` cannot be recycled.
            unsafe {
                let _ = libc::kill(-pgid, libc::SIGTERM);
            }
            let deadline = Instant::now() + UNIX_TERM_GRACE;
            while Instant::now() < deadline {
                if let Ok(Some(_)) = child.try_wait() {
                    *reaped = true;
                    break;
                }
                thread::sleep(Duration::from_millis(15));
            }
            if !*reaped {
                // SAFETY: Still unreaped owned process group.
                unsafe {
                    let _ = libc::kill(-pgid, libc::SIGKILL);
                }
            }
        }
    }

    if !*reaped {
        let _ = child.kill();
        let _ = child.wait();
        *reaped = true;
    }
}

fn classify_exit_status(status: ExitStatus) -> OwnedProcessExit {
    match status.code() {
        Some(0) => OwnedProcessExit::Completed { code: 0 },
        Some(code) => OwnedProcessExit::Failed { code: Some(code) },
        None => OwnedProcessExit::Failed { code: None },
    }
}

fn current_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Validates an owned command launch specification strictly without invoking a
/// shell or allowing device paths / batch shims / non-absolute paths.
pub fn validate_command_spec(
    spec: &OwnedCommandSpec,
    is_windows: bool,
) -> Result<(), &'static str> {
    if spec.program.as_os_str().is_empty()
        || !spec.program.is_absolute()
        || path_contains_nul(&spec.program)
        || path_contains_newline(&spec.program)
    {
        return Err("invalid_request");
    }
    if spec.args.len() > MAX_ARGS_COUNT
        || spec
            .args
            .iter()
            .any(|arg| arg.len() > MAX_ARG_BYTES || arg.contains('\0'))
    {
        return Err("invalid_request");
    }
    if spec.cwd.as_os_str().is_empty() || !spec.cwd.is_absolute() || path_contains_nul(&spec.cwd) {
        return Err("invalid_request");
    }
    for (k, v) in &spec.env {
        if k.is_empty() || k.contains('\0') || k.contains('=') || v.contains('\0') {
            return Err("invalid_request");
        }
    }

    if is_windows {
        let program_text = spec.program.to_string_lossy();
        if is_windows_device_path_str(&program_text) {
            return Err("invalid_request");
        }
        // Refuse .bat/.cmd shims that Rust's Command implicitly executes via cmd.exe.
        if is_windows_batch_shim_str(&program_text) {
            return Err("operation_restricted");
        }
        let cwd_text = spec.cwd.to_string_lossy();
        if is_windows_device_path_str(&cwd_text) {
            return Err("invalid_request");
        }
    }

    let cwd_meta = std::fs::metadata(&spec.cwd).map_err(|_| "invalid_request")?;
    if !cwd_meta.is_dir() {
        return Err("invalid_request");
    }
    if let Ok(prog_meta) = std::fs::metadata(&spec.program)
        && prog_meta.is_dir()
    {
        return Err("invalid_request");
    }
    Ok(())
}

pub fn is_windows_batch_shim_str(raw: &str) -> bool {
    let trimmed = raw.trim_end_matches([' ', '\t', '.']);
    if trimmed.is_empty() {
        return false;
    }
    let base_start = trimmed
        .rfind(['/', '\\'])
        .map(|idx| idx + 1)
        .unwrap_or_else(|| {
            let bytes = trimmed.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                2
            } else {
                0
            }
        });
    let lower = trimmed[base_start..].to_ascii_lowercase();
    lower.ends_with(".bat") || lower.ends_with(".cmd")
}

pub fn is_windows_device_path_str(raw: &str) -> bool {
    let normalized = raw.replace('/', "\\").to_ascii_lowercase();
    normalized.starts_with(r"\\.\")
        || normalized.starts_with(r"\??\")
        || normalized.starts_with(r"\\?\pipe\")
}

#[cfg(windows)]
fn path_contains_nul(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().any(|u| u == 0)
}

#[cfg(unix)]
fn path_contains_nul(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().contains(&0)
}

#[cfg(not(any(windows, unix)))]
fn path_contains_nul(path: &Path) -> bool {
    path.to_string_lossy().contains('\0')
}

#[cfg(windows)]
fn path_contains_newline(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .any(|u| u == u16::from(b'\r') || u == u16::from(b'\n'))
}

#[cfg(unix)]
fn path_contains_newline(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str()
        .as_bytes()
        .iter()
        .any(|&b| b == b'\r' || b == b'\n')
}

#[cfg(not(any(windows, unix)))]
fn path_contains_newline(path: &Path) -> bool {
    path.to_string_lossy().contains(['\r', '\n'])
}
