//! Direct child-process launch, loopback URL handshake, and race-free
//! process-tree cleanup for `opencode serve --stdio`.

use std::io::Read;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::Value;

use crate::protocol::AgentDecoder;

use super::super::DriverResult;

/// Matches `START_TIMEOUT_MS` in `src/agent-host/opencode/server.ts`.
pub(super) const START_TIMEOUT: Duration = Duration::from_secs(20);
/// Matches `FAILED_EXIT_MS` in `src/agent-host/opencode/server.ts`.
const GRACEFUL_EXIT_TIMEOUT: Duration = Duration::from_millis(500);
const FORCE_EXIT_GRACE: Duration = Duration::from_millis(150);
const MAX_STARTUP_LINE_BYTES: usize = 64 * 1024;
const STDOUT_CHUNK_BYTES: usize = 4 * 1024;
const STARTUP_POLL_STEP: Duration = Duration::from_millis(25);

/// Validates the listening URL printed by `opencode serve --stdio`:
/// strictly `http://127.0.0.1:<1..=65535>` with no path, query, fragment, or userinfo.
pub(super) fn validate_loopback_base_url(url: &str) -> Option<&str> {
    let port_str = url.strip_prefix("http://127.0.0.1:")?;
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(url)
}

/// Parses one JSON stdout line printed by `opencode serve --stdio`.
pub(super) fn listening_url(line: &str) -> Option<String> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let url = value.get("url").and_then(Value::as_str)?;
    validate_loopback_base_url(url).map(str::to_owned)
}

/// Generates a fresh 32-byte base64url password passed exclusively via `OPENCODE_PASSWORD`.
pub(super) fn generate_password() -> DriverResult<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "spawn_failed")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

struct ChildGuard {
    child: Child,
    #[cfg(windows)]
    job: Option<crate::pty::windows_job::WindowsJobGroup>,
    cached_status: Option<ExitStatus>,
    reaped: bool,
}

impl ChildGuard {
    fn spawn(
        program: &Path,
        args: &[String],
        cwd: &Path,
        password: &str,
        extra_env: &[(&str, &str)],
    ) -> DriverResult<Self> {
        let cwd_meta = std::fs::metadata(cwd).map_err(|_| "invalid_request")?;
        if !cwd_meta.is_dir() {
            return Err("invalid_request");
        }
        if let Ok(program_meta) = std::fs::metadata(program)
            && program_meta.is_dir()
        {
            return Err("invalid_request");
        }

        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .env("OPENCODE_PASSWORD", password)
            // Keep project config disabled by default, matching `HELD_ENV` in `folders.ts`.
            .env("OPENCODE_DISABLE_PROJECT_CONFIG", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        for &(k, v) in extra_env {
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
            // SAFETY: `setpgid(0, 0)` is async-signal-safe and isolates the child tree for cleanup.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setpgid(0, 0) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }

        #[allow(unused_mut)]
        let mut child = cmd.spawn().map_err(|_| "spawn_failed")?;
        #[allow(unused_mut)]
        let (mut cached_status, mut reaped) = (None, false);

        #[cfg(windows)]
        let job = {
            use std::os::windows::io::AsRawHandle;
            match job.assign_process(child.as_raw_handle()) {
                Ok(()) => Some(job),
                Err(_) => match child.try_wait() {
                    Ok(Some(status)) => {
                        cached_status = Some(status);
                        reaped = true;
                        None
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err("spawn_failed");
                    }
                },
            }
        };

        Ok(Self {
            child,
            #[cfg(windows)]
            job,
            cached_status,
            reaped,
        })
    }

    fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
        self.child.stdout.take()
    }

    fn wait_until(&mut self, deadline: Instant) -> Option<ExitStatus> {
        if let Some(status) = self.cached_status.take() {
            return Some(status);
        }
        if self.reaped {
            return None;
        }
        let status = wait_child_until(&mut self.child, deadline);
        if status.is_some() {
            self.reaped = true;
        }
        status
    }

    #[cfg(windows)]
    fn terminate_job_only(&self) {
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
    }

    fn terminate_and_reap(&mut self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
        #[cfg(unix)]
        if !self.reaped {
            let pid = self.child.id();
            if let Ok(pgid) = i32::try_from(pid)
                && pgid > 0
            {
                // SAFETY: Child was placed in its own process group (`pgid == pid`) in pre_exec
                // and has not been reaped yet, so the process group ID cannot have been recycled.
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            }
        }
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.terminate_and_reap();
    }
}

struct StartupState {
    url: Option<String>,
    closed: bool,
}

struct SharedStartup {
    state: Mutex<StartupState>,
    notify: Condvar,
    exited: AtomicBool,
}

impl SharedStartup {
    fn new() -> Self {
        Self {
            state: Mutex::new(StartupState {
                url: None,
                closed: false,
            }),
            notify: Condvar::new(),
            exited: AtomicBool::new(false),
        }
    }

    fn set_url(&self, url: String) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.url.is_none() {
            guard.url = Some(url);
            self.notify.notify_all();
        }
    }

    fn mark_closed(&self) {
        self.exited.store(true, Ordering::Release);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.closed = true;
        self.notify.notify_all();
    }
}

pub(super) enum StartupOutcome {
    Ready(ServerProcess),
    Cancelled,
}

/// Manages a running `opencode serve --stdio` subprocess and guarantees
/// race-free process-tree teardown on completion, cancellation, error, or drop.
pub(super) struct ServerProcess {
    child: ChildGuard,
    stdin: Option<ChildStdin>,
    url: String,
    password: String,
    shared: Arc<SharedStartup>,
    stdout_drainer: Option<JoinHandle<()>>,
    cleaned_up: bool,
}

impl ServerProcess {
    /// Spawns `opencode serve --stdio` directly and waits for its loopback URL JSON line.
    /// Returns `Err("needs_host")` if the binary cannot start a serve endpoint (e.g. older
    /// OpenCode versions that lack `serve --stdio`), before any session side effects occur.
    pub(super) fn spawn(
        program: &Path,
        args: &[String],
        cwd: &Path,
        timeout: Duration,
        is_cancelled: &mut dyn FnMut() -> bool,
    ) -> DriverResult<StartupOutcome> {
        Self::spawn_with_env(program, args, cwd, &[], timeout, is_cancelled)
    }

    pub(super) fn spawn_with_env(
        program: &Path,
        args: &[String],
        cwd: &Path,
        extra_env: &[(&str, &str)],
        timeout: Duration,
        is_cancelled: &mut dyn FnMut() -> bool,
    ) -> DriverResult<StartupOutcome> {
        let password = generate_password()?;
        let mut child = ChildGuard::spawn(program, args, cwd, &password, extra_env)?;
        let stdin = child.take_stdin().ok_or("spawn_failed")?;
        let stdout = child.take_stdout().ok_or("spawn_failed")?;

        let shared = Arc::new(SharedStartup::new());
        let reader_shared = Arc::clone(&shared);
        let stdout_drainer = thread::Builder::new()
            .name("kettu-opencode-stdout".to_owned())
            .spawn(move || drain_stdout_and_find_url(stdout, reader_shared))
            .map_err(|_| "spawn_failed")?;

        let mut proc = Self {
            child,
            stdin: Some(stdin),
            url: String::new(),
            password,
            shared: Arc::clone(&shared),
            stdout_drainer: Some(stdout_drainer),
            cleaned_up: false,
        };

        let deadline = Instant::now() + timeout;
        loop {
            if is_cancelled() {
                proc.shutdown(false);
                return Ok(StartupOutcome::Cancelled);
            }
            let guard = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(url) = guard.url.clone() {
                drop(guard);
                proc.url = url;
                return Ok(StartupOutcome::Ready(proc));
            }
            if guard.closed {
                drop(guard);
                proc.shutdown(false);
                // Child exited before printing a listening URL (e.g. older CLI without `serve --stdio`).
                return Err("needs_host");
            }
            let now = Instant::now();
            if now >= deadline {
                drop(guard);
                proc.shutdown(false);
                return Err("needs_host");
            }
            let step = deadline
                .saturating_duration_since(now)
                .min(STARTUP_POLL_STEP);
            let _ = shared
                .notify
                .wait_timeout(guard, step)
                .unwrap_or_else(|e| e.into_inner());
        }
    }

    pub(super) fn url(&self) -> &str {
        &self.url
    }

    pub(super) fn password(&self) -> &str {
        &self.password
    }

    pub(super) fn has_exited(&self) -> bool {
        self.shared.exited.load(Ordering::Acquire)
    }

    pub(super) fn shutdown(&mut self, graceful: bool) {
        if self.cleaned_up {
            return;
        }
        self.cleaned_up = true;

        // Close stdin first so `opencode serve --stdio` observes EOF and exits cleanly.
        drop(self.stdin.take());

        let grace = if graceful {
            GRACEFUL_EXIT_TIMEOUT
        } else {
            FORCE_EXIT_GRACE
        };
        let deadline = Instant::now() + grace;
        if self.child.wait_until(deadline).is_some() {
            #[cfg(windows)]
            self.child.terminate_job_only();
        } else {
            self.child.terminate_and_reap();
        }

        if let Some(handle) = self.stdout_drainer.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        self.shutdown(false);
    }
}

fn drain_stdout_and_find_url<R: Read>(mut reader: R, shared: Arc<SharedStartup>) {
    let mut decoder = AgentDecoder::new("jsonl", MAX_STARTUP_LINE_BYTES).ok();
    let mut found = false;
    let mut buf = [0u8; STDOUT_CHUNK_BYTES];

    loop {
        match reader.read(&mut buf) {
            Ok(0) => {
                if !found && let Some(dec) = decoder.as_mut() {
                    for record in dec.finish().into_iter().flatten() {
                        if let Some(url) = listening_url(&record) {
                            shared.set_url(url);
                            break;
                        }
                    }
                }
                break;
            }
            Ok(n) => {
                if !found && let Some(dec) = decoder.as_mut() {
                    for record in dec.push(&buf[..n]).into_iter().flatten() {
                        if let Some(url) = listening_url(&record) {
                            shared.set_url(url);
                            found = true;
                            decoder = None;
                            break;
                        }
                    }
                }
                // After URL is found, keep draining stdout so OpenCode never blocks on a full pipe.
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    shared.mark_closed();
}

#[cfg(windows)]
fn wait_child_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    if let Ok(Some(status)) = child.try_wait() {
        return Some(status);
    }
    let wait_ms = deadline
        .saturating_duration_since(Instant::now())
        .as_millis()
        .min((u32::MAX - 1) as u128) as u32;
    if wait_ms > 0 {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: `child` owns a live Windows process handle for this call.
        if unsafe { WaitForSingleObject(child.as_raw_handle(), wait_ms) } == WAIT_OBJECT_0 {
            return child.wait().ok();
        }
    }
    child.try_wait().ok().flatten()
}

#[cfg(not(windows))]
fn wait_child_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    let mut sleep_ms = 1u64;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return child.try_wait().ok().flatten();
        }
        thread::sleep(remaining.min(Duration::from_millis(sleep_ms)));
        sleep_ms = (sleep_ms * 2).min(15);
    }
}
