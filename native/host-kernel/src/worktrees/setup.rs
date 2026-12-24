//! Managed worktree setup command execution on Tokio.
//!
//! Spawns the user's configured setup command through their shell with verbatim Windows `cmd.exe`
//! argument support, hidden Windows console, Windows Job Object (without kill-on-close so normal
//! exits preserve intentionally started background processes) / Unix process-group supervision,
//! incremental UTF-8 streaming output with timeout-aware backpressure, bounded tail retention,
//! exit pipe draining, and graceful SIGTERM -> SIGKILL / Job termination on cancellation or
//! timeout.

use crate::process_status::os_error_code;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::pin::Pin;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use napi::bindgen_prelude::{Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::{Mutex as AsyncMutex, mpsc, watch};
use tokio::time::{Instant, Sleep};

const READ_CHUNK_BYTES: usize = 8 * 1024;
const STREAM_CHANNEL_CAPACITY: usize = 64;
const DEFAULT_STOP_GRACE_MS: u32 = 3_000;
const MAX_STOP_GRACE_MS: u32 = 30_000;
const DEFAULT_DRAIN_MS: u32 = 1_000;
const MAX_DRAIN_MS: u32 = 30_000;
const DEFAULT_TAIL_LIMIT_BYTES: usize = 64 * 1024;
const MAX_TAIL_LIMIT_BYTES: usize = 1024 * 1024;
const KILL_REAP_GRACE: Duration = Duration::from_millis(1_000);
#[cfg(unix)]
const GROUP_POLL_INTERVAL: Duration = Duration::from_millis(25);

#[cfg(windows)]
struct SetupWindowsJob {
    handle: std::os::windows::io::OwnedHandle,
}

#[cfg(windows)]
impl SetupWindowsJob {
    /// Creates a Windows Job Object WITHOUT `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
    /// Normal setup exits drop the handle without terminating background processes started by the
    /// user's setup command, while cancellation or timeout explicitly invokes `terminate()` to
    /// stop the entire process tree atomically.
    fn for_child(child: &mut Child) -> io::Result<Option<Self>> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use std::ptr::null;
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};

        let raw = unsafe { CreateJobObjectW(null(), null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        let child_handle = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("Missing setup child process handle"))?;
        let assigned = unsafe { AssignProcessToJobObject(handle.as_raw_handle(), child_handle) };
        if assigned != 0 {
            return Ok(Some(Self { handle }));
        }
        let err = io::Error::last_os_error();
        if child.try_wait()?.is_some() {
            return Ok(None);
        }
        Err(err)
    }

    fn has_members(&self) -> io::Result<bool> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
            QueryInformationJobObject,
        };
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let ok = unsafe {
            QueryInformationJobObject(
                self.handle.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                std::mem::size_of_val(&info) as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.ActiveProcesses > 0)
    }

    fn terminate(&self) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;

        let ok = unsafe { TerminateJobObject(self.handle.as_raw_handle(), 1) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[napi(object)]
pub struct WorktreeSetupRequest {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Option<BTreeMap<String, String>>,
    pub windows_verbatim_arguments: bool,
    pub timeout_ms: u32,
    pub stop_grace_ms: Option<u32>,
    pub drain_ms: Option<u32>,
    pub tail_limit_bytes: Option<u32>,
    pub stream_output: Option<bool>,
}

#[derive(Clone)]
#[napi(object, object_from_js = false, use_nullable = true)]
pub struct WorktreeSetupOutput {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub tail: String,
}

#[napi]
pub struct NativeWorktreeSetup {
    pid: u32,
    inner: Arc<SetupInner>,
}

struct SetupInner {
    exited: Arc<AtomicBool>,
    chunks: AsyncMutex<Option<mpsc::Receiver<String>>>,
    cancel_tx: watch::Sender<bool>,
    done_rx: watch::Receiver<Option<WorktreeSetupOutput>>,
}

#[napi]
impl NativeWorktreeSetup {
    #[napi(getter)]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    #[napi(getter)]
    pub fn exited(&self) -> bool {
        self.inner.exited.load(Ordering::Acquire)
    }

    #[napi]
    pub fn next_chunk<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, Option<String>>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move {
            let mut guard = inner.chunks.lock().await;
            let Some(rx) = guard.as_mut() else {
                return Ok(None);
            };
            match rx.recv().await {
                Some(chunk) => Ok(Some(chunk)),
                None => {
                    *guard = None;
                    Ok(None)
                }
            }
        })
    }

    #[napi]
    pub fn wait<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, WorktreeSetupOutput>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move {
            let mut rx = inner.done_rx.clone();
            rx.wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|guard| guard.clone())
                .ok_or_else(|| Error::from_reason("Setup process supervisor stopped"))
        })
    }

    #[napi]
    pub fn cancel(&self) {
        self.inner.cancel_tx.send_replace(true);
    }
}

impl Drop for NativeWorktreeSetup {
    fn drop(&mut self) {
        // Only cancel if the setup supervisor has not already finished cleanly, so dropping a
        // completed handle never triggers termination of a legitimately started background job.
        if self.inner.done_rx.borrow().is_none() {
            self.cancel();
        }
    }
}

fn validate_and_build_command(
    request: &WorktreeSetupRequest,
) -> std::result::Result<Command, &'static str> {
    if request.command.is_empty() || request.command.contains(['\0', '\r', '\n']) {
        return Err("EINVAL");
    }
    if request.cwd.is_empty() || request.cwd.contains('\0') {
        return Err("EINVAL");
    }
    for arg in &request.args {
        if arg.contains('\0') {
            return Err("EINVAL");
        }
    }
    if let Some(env) = &request.env {
        for (name, value) in env {
            if name.is_empty() || name.contains(['\0', '=']) || value.contains('\0') {
                return Err("EINVAL");
            }
        }
    }

    let mut cmd = Command::new(&request.command);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if request.windows_verbatim_arguments {
            for arg in &request.args {
                cmd.as_std_mut().raw_arg(arg);
            }
        } else {
            cmd.args(&request.args);
        }
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        cmd.args(&request.args);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.as_std_mut().process_group(0);
    }

    cmd.current_dir(&request.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    if let Some(env) = &request.env {
        cmd.env_clear().envs(env);
    }

    Ok(cmd)
}

#[napi]
pub async fn spawn_worktree_setup(request: WorktreeSetupRequest) -> Result<NativeWorktreeSetup> {
    let mut cmd = validate_and_build_command(&request)
        .map_err(|code| Error::from_reason(format!("Invalid setup command parameters ({code})")))?;

    let stop_grace = Duration::from_millis(u64::from(
        request
            .stop_grace_ms
            .unwrap_or(DEFAULT_STOP_GRACE_MS)
            .min(MAX_STOP_GRACE_MS),
    ));
    let drain = Duration::from_millis(u64::from(
        request
            .drain_ms
            .unwrap_or(DEFAULT_DRAIN_MS)
            .min(MAX_DRAIN_MS),
    ));
    let tail_limit = request
        .tail_limit_bytes
        .map_or(DEFAULT_TAIL_LIMIT_BYTES, |limit| limit as usize)
        .min(MAX_TAIL_LIMIT_BYTES);
    let timeout = Duration::from_millis(u64::from(request.timeout_ms));
    let stream_output = request.stream_output.unwrap_or(false);

    let mut child = cmd.spawn().map_err(|err| {
        let code = os_error_code(&err);
        // Never leak command text, paths, or environment values in errors.
        Error::from_reason(format!("Failed to start setup command ({code})"))
    })?;

    let pid = child.id().unwrap_or(0);
    #[cfg(windows)]
    let job = match SetupWindowsJob::for_child(&mut child) {
        Ok(job) => job,
        Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(KILL_REAP_GRACE, child.wait()).await;
            return Err(Error::from_reason("Cannot supervise setup command"));
        }
    };

    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.start_kill();
        let _ = tokio::time::timeout(KILL_REAP_GRACE, child.wait()).await;
        return Err(Error::from_reason("Cannot attach setup command output"));
    };

    let (cancel_tx, cancel_rx) = watch::channel(false);
    let (done_tx, done_rx) = watch::channel(None);
    let (chunk_tx, chunk_rx) = if stream_output {
        let (tx, rx) = mpsc::channel(STREAM_CHANNEL_CAPACITY);
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };

    let exited = Arc::new(AtomicBool::new(false));
    tokio::spawn(supervise_setup(
        SetupSupervisor {
            exited: Arc::clone(&exited),
            child,
            #[cfg(unix)]
            pid: (pid > 0).then_some(pid),
            #[cfg(windows)]
            job,
            stdout,
            stderr,
            timeout,
            stop_grace,
            drain,
            tail_limit,
        },
        cancel_rx,
        chunk_tx,
        done_tx,
    ));

    Ok(NativeWorktreeSetup {
        pid,
        inner: Arc::new(SetupInner {
            exited,
            chunks: AsyncMutex::new(chunk_rx),
            cancel_tx,
            done_rx,
        }),
    })
}

struct SetupSupervisor {
    exited: Arc<AtomicBool>,
    child: Child,
    #[cfg(unix)]
    pid: Option<u32>,
    #[cfg(windows)]
    job: Option<SetupWindowsJob>,
    stdout: tokio::process::ChildStdout,
    stderr: tokio::process::ChildStderr,
    timeout: Duration,
    stop_grace: Duration,
    drain: Duration,
    tail_limit: usize,
}

enum EmitStop {
    Continue,
    Cancelled,
    TimedOut,
    DrainExpired,
}

async fn supervise_setup(
    mut sup: SetupSupervisor,
    mut cancel_rx: watch::Receiver<bool>,
    mut chunk_tx: Option<mpsc::Sender<String>>,
    done_tx: watch::Sender<Option<WorktreeSetupOutput>>,
) {
    let mut out_buf = [0u8; READ_CHUNK_BYTES];
    let mut err_buf = [0u8; READ_CHUNK_BYTES];
    let mut out_dec = Utf8StreamDecoder::default();
    let mut err_dec = Utf8StreamDecoder::default();
    let mut tail = TailBuffer::new(sup.tail_limit);

    let mut reading_stdout = true;
    let mut reading_stderr = true;
    let mut status: Option<ExitStatus> = None;
    let mut timed_out = false;
    let mut cancelled = false;

    let run_deadline = Instant::now() + sup.timeout;
    let run_sleep = tokio::time::sleep_until(run_deadline);
    tokio::pin!(run_sleep);

    let mut drain_deadline: Option<Instant> = None;

    while status.is_none() || reading_stdout || reading_stderr {
        let next_drain = drain_deadline;
        let emit_stop = tokio::select! {
            biased;
            _ = wait_true(&mut cancel_rx) => {
                cancelled = true;
                break;
            }
            _ = &mut run_sleep, if status.is_none() => {
                timed_out = true;
                break;
            }
            _ = async {
                if let Some(at) = next_drain {
                    tokio::time::sleep_until(at).await;
                }
            }, if next_drain.is_some() => {
                break;
            }
            exit = sup.child.wait(), if status.is_none() => {
                status = exit.ok();
                if status.is_none() {
                    break;
                }
                sup.exited.store(true, Ordering::Release);
                drain_deadline = Some(Instant::now() + sup.drain);
                EmitStop::Continue
            }
            res = sup.stdout.read(&mut out_buf), if reading_stdout => {
                match res {
                    Ok(0) => {
                        reading_stdout = false;
                        let flushed = out_dec.finish();
                        if !flushed.is_empty() {
                            tail.push_str(&flushed);
                            emit_chunk(
                                &mut chunk_tx,
                                flushed,
                                &mut cancel_rx,
                                &mut run_sleep,
                                status.is_none(),
                                drain_deadline,
                            )
                            .await
                        } else {
                            EmitStop::Continue
                        }
                    }
                    Ok(n) => {
                        let text = out_dec.push(&out_buf[..n]);
                        if !text.is_empty() {
                            tail.push_str(&text);
                            emit_chunk(
                                &mut chunk_tx,
                                text,
                                &mut cancel_rx,
                                &mut run_sleep,
                                status.is_none(),
                                drain_deadline,
                            )
                            .await
                        } else {
                            EmitStop::Continue
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => EmitStop::Continue,
                    Err(_) => {
                        reading_stdout = false;
                        EmitStop::Continue
                    }
                }
            }
            res = sup.stderr.read(&mut err_buf), if reading_stderr => {
                match res {
                    Ok(0) => {
                        reading_stderr = false;
                        let flushed = err_dec.finish();
                        if !flushed.is_empty() {
                            tail.push_str(&flushed);
                            emit_chunk(
                                &mut chunk_tx,
                                flushed,
                                &mut cancel_rx,
                                &mut run_sleep,
                                status.is_none(),
                                drain_deadline,
                            )
                            .await
                        } else {
                            EmitStop::Continue
                        }
                    }
                    Ok(n) => {
                        let text = err_dec.push(&err_buf[..n]);
                        if !text.is_empty() {
                            tail.push_str(&text);
                            emit_chunk(
                                &mut chunk_tx,
                                text,
                                &mut cancel_rx,
                                &mut run_sleep,
                                status.is_none(),
                                drain_deadline,
                            )
                            .await
                        } else {
                            EmitStop::Continue
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => EmitStop::Continue,
                    Err(_) => {
                        reading_stderr = false;
                        EmitStop::Continue
                    }
                }
            }
        };

        match emit_stop {
            EmitStop::Continue => {}
            EmitStop::Cancelled => {
                cancelled = true;
                break;
            }
            EmitStop::TimedOut => {
                timed_out = true;
                break;
            }
            EmitStop::DrainExpired => break,
        }
    }

    // Flush any remaining partial UTF-8 bytes before closing the stream channel.
    for flushed in [out_dec.finish(), err_dec.finish()] {
        if !flushed.is_empty() {
            tail.push_str(&flushed);
            if let Some(tx) = chunk_tx.as_ref() {
                let _ = tx.try_send(flushed);
            }
        }
    }

    drop(sup.stdout);
    drop(sup.stderr);
    drop(chunk_tx);

    if cancelled || timed_out {
        terminate_setup_tree(
            &mut sup.child,
            status.is_some(),
            #[cfg(unix)]
            sup.pid,
            #[cfg(windows)]
            sup.job.as_ref(),
            sup.stop_grace,
        )
        .await;
    }

    let output = WorktreeSetupOutput {
        exit_code: if cancelled || timed_out {
            None
        } else {
            status.and_then(|s| s.code())
        },
        timed_out,
        cancelled,
        tail: tail.into_string(),
    };
    done_tx.send_replace(Some(output));
}

async fn emit_chunk(
    chunk_tx: &mut Option<mpsc::Sender<String>>,
    chunk: String,
    cancel_rx: &mut watch::Receiver<bool>,
    run_sleep: &mut Pin<&mut Sleep>,
    running: bool,
    drain_deadline: Option<Instant>,
) -> EmitStop {
    let Some(tx) = chunk_tx.as_ref() else {
        return EmitStop::Continue;
    };
    tokio::select! {
        biased;
        _ = wait_true(cancel_rx) => EmitStop::Cancelled,
        _ = run_sleep.as_mut(), if running => EmitStop::TimedOut,
        _ = async {
            if let Some(at) = drain_deadline {
                tokio::time::sleep_until(at).await;
            }
        }, if drain_deadline.is_some() => EmitStop::DrainExpired,
        res = tx.send(chunk) => {
            if res.is_err() {
                *chunk_tx = None;
            }
            EmitStop::Continue
        }
    }
}

#[cfg(unix)]
fn is_process_group_alive(pgid: libc::pid_t) -> bool {
    // `kill(-pgid, 0) == 0` succeeds only while at least one process we own remains in `pgid`.
    // Both `ESRCH` (no members left) and `EPERM` (owned by another user) return false.
    unsafe { libc::kill(-pgid, 0) == 0 }
}

#[cfg(unix)]
async fn wait_and_kill_process_group(pgid: libc::pid_t, grace_deadline: Instant) {
    if !is_process_group_alive(pgid) {
        return;
    }
    loop {
        let now = Instant::now();
        if now >= grace_deadline {
            // The group stayed continuously occupied by our surviving processes until grace
            // expired, so `pgid` could not have been recycled by the kernel.
            if is_process_group_alive(pgid) {
                unsafe {
                    let _ = libc::kill(-pgid, libc::SIGKILL);
                }
            }
            return;
        }
        let step = grace_deadline
            .saturating_duration_since(now)
            .min(GROUP_POLL_INTERVAL);
        tokio::time::sleep(step).await;
        if !is_process_group_alive(pgid) {
            return;
        }
    }
}

async fn terminate_setup_tree(
    child: &mut Child,
    reaped: bool,
    #[cfg(unix)] pid: Option<u32>,
    #[cfg(windows)] job: Option<&SetupWindowsJob>,
    stop_grace: Duration,
) {
    #[cfg(unix)]
    {
        let pgid = pid
            .and_then(|id| libc::pid_t::try_from(id).ok())
            .filter(|&id| id > 0);
        let grace_deadline = Instant::now() + stop_grace;
        if reaped {
            if let Some(pgid) = pgid
                && is_process_group_alive(pgid)
            {
                unsafe {
                    let _ = libc::kill(-pgid, libc::SIGTERM);
                }
                wait_and_kill_process_group(pgid, grace_deadline).await;
            }
            return;
        }

        if let Some(pgid) = pgid {
            unsafe {
                let _ = libc::kill(-pgid, libc::SIGTERM);
                let _ = libc::kill(pgid, libc::SIGTERM);
            }
        }
        if tokio::time::timeout(stop_grace, child.wait()).await.is_ok() {
            // The shell leader exited on SIGTERM, but descendants in its process group may ignore
            // SIGTERM; monitor the group for the remainder of `stop_grace` and SIGKILL if needed.
            if let Some(pgid) = pgid {
                wait_and_kill_process_group(pgid, grace_deadline).await;
            }
            return;
        }
        if let Some(pgid) = pgid {
            unsafe {
                let _ = libc::kill(-pgid, libc::SIGKILL);
                let _ = libc::kill(pgid, libc::SIGKILL);
            }
        }
        let _ = child.start_kill();
        let _ = tokio::time::timeout(KILL_REAP_GRACE, child.wait()).await;
    }

    #[cfg(windows)]
    {
        let _ = stop_grace;
        let job_killed = job.is_some_and(|group| group.terminate().is_ok());
        if !job_killed && !reaped {
            let _ = child.start_kill();
        }
        if !reaped {
            let _ = tokio::time::timeout(KILL_REAP_GRACE, child.wait()).await;
        }
        // TerminateJobObject starts asynchronous termination. A setup retry must
        // not race children that are still releasing their worktree handles.
        if let Some(group) = job
            && job_killed
        {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && group.has_members().unwrap_or(true) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = stop_grace;
        if !reaped {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(KILL_REAP_GRACE, child.wait()).await;
        }
    }
}

async fn wait_true(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|value| *value).await;
}

/// Incremental UTF-8 decoder holding at most 3 trailing incomplete bytes across pipe reads.
#[derive(Default)]
struct Utf8StreamDecoder {
    pending: Vec<u8>,
}

impl Utf8StreamDecoder {
    fn push(&mut self, bytes: &[u8]) -> String {
        if bytes.is_empty() {
            return String::new();
        }
        let mut combined;
        let slice = if self.pending.is_empty() {
            bytes
        } else {
            combined = std::mem::take(&mut self.pending);
            combined.extend_from_slice(bytes);
            combined.as_slice()
        };

        let mut out = String::new();
        let mut cursor = slice;
        loop {
            match std::str::from_utf8(cursor) {
                Ok(valid) => {
                    out.push_str(valid);
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        // SAFETY: `from_utf8` verified `cursor[..valid_up_to]` is valid UTF-8.
                        out.push_str(unsafe {
                            std::str::from_utf8_unchecked(&cursor[..valid_up_to])
                        });
                    }
                    match err.error_len() {
                        None => {
                            self.pending.extend_from_slice(&cursor[valid_up_to..]);
                            break;
                        }
                        Some(invalid_len) => {
                            out.push('\u{FFFD}');
                            cursor = &cursor[valid_up_to + invalid_len..];
                        }
                    }
                }
            }
        }
        out
    }

    fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let leftover = std::mem::take(&mut self.pending);
        String::from_utf8_lossy(&leftover).into_owned()
    }
}

struct TailBuffer {
    bytes: VecDeque<u8>,
    limit: usize,
}

impl TailBuffer {
    fn new(limit: usize) -> Self {
        Self {
            bytes: VecDeque::with_capacity(limit.min(64 * 1024)),
            limit,
        }
    }

    fn push_str(&mut self, text: &str) {
        let data = text.as_bytes();
        if self.limit == 0 || data.is_empty() {
            return;
        }
        if data.len() >= self.limit {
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
        }
        self.bytes.extend(data);
    }

    fn into_string(self) -> String {
        let mut raw = Vec::with_capacity(self.bytes.len());
        let (front, back) = self.bytes.as_slices();
        raw.extend_from_slice(front);
        raw.extend_from_slice(back);
        let mut start = 0usize;
        while start < raw.len() && start < 3 && (raw[start] & 0b1100_0000) == 0b1000_0000 {
            start += 1;
        }
        String::from_utf8_lossy(&raw[start..]).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_request(command: &str) -> WorktreeSetupRequest {
        WorktreeSetupRequest {
            command: command.to_string(),
            args: Vec::new(),
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            env: None,
            windows_verbatim_arguments: false,
            timeout_ms: 5_000,
            stop_grace_ms: Some(100),
            drain_ms: Some(100),
            tail_limit_bytes: Some(1024),
            stream_output: Some(true),
        }
    }

    #[test]
    fn validates_setup_requests_strictly() {
        assert_eq!(
            validate_and_build_command(&sample_request("")).err(),
            Some("EINVAL")
        );
        assert_eq!(
            validate_and_build_command(&sample_request("sh\n-c")).err(),
            Some("EINVAL")
        );
        let mut bad_cwd = sample_request("sh");
        bad_cwd.cwd = String::new();
        assert_eq!(validate_and_build_command(&bad_cwd).err(), Some("EINVAL"));

        let mut nul_arg = sample_request("sh");
        nul_arg.args = vec!["echo\0secret".to_string()];
        assert_eq!(validate_and_build_command(&nul_arg).err(), Some("EINVAL"));

        let mut bad_env = sample_request("sh");
        bad_env.env = Some(BTreeMap::from([("A=B".to_string(), "token".to_string())]));
        assert_eq!(validate_and_build_command(&bad_env).err(), Some("EINVAL"));
    }

    #[test]
    fn utf8_stream_decoder_handles_split_multibyte_sequences() {
        let mut dec = Utf8StreamDecoder::default();
        let bytes = "你好世界".as_bytes();
        let mut out = String::new();
        for chunk in bytes.chunks(2) {
            out.push_str(&dec.push(chunk));
        }
        out.push_str(&dec.finish());
        assert_eq!(out, "你好世界");
    }

    #[test]
    fn tail_buffer_keeps_valid_utf8_suffix() {
        let mut tail = TailBuffer::new(5);
        tail.push_str("你好世界");
        assert_eq!(tail.into_string(), "界");
    }

    #[test]
    fn types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<WorktreeSetupRequest>();
        assert_send::<WorktreeSetupOutput>();
        assert_send::<NativeWorktreeSetup>();
    }

    #[tokio::test]
    async fn runs_shell_command_streams_output_and_enforces_timeout() {
        #[cfg(windows)]
        let (shell, echo_args, verbatim) = (
            std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_string()),
            vec![
                "/d".to_string(),
                "/s".to_string(),
                "/c".to_string(),
                "\"echo hello-setup && echo err-line 1>&2\"".to_string(),
            ],
            true,
        );
        #[cfg(not(windows))]
        let (shell, echo_args, verbatim) = (
            "/bin/sh".to_string(),
            vec![
                "-c".to_string(),
                "echo hello-setup; echo err-line >&2".to_string(),
            ],
            false,
        );

        let handle = spawn_worktree_setup(WorktreeSetupRequest {
            command: shell.clone(),
            args: echo_args,
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            env: None,
            windows_verbatim_arguments: verbatim,
            timeout_ms: 5_000,
            stop_grace_ms: Some(200),
            drain_ms: Some(200),
            tail_limit_bytes: Some(4096),
            stream_output: Some(true),
        })
        .await
        .unwrap();

        let mut streamed = String::new();
        {
            let mut guard = handle.inner.chunks.lock().await;
            let rx = guard.as_mut().unwrap();
            while let Some(chunk) = rx.recv().await {
                streamed.push_str(&chunk);
            }
        }
        let mut done_rx = handle.inner.done_rx.clone();
        let out = done_rx
            .wait_for(Option::is_some)
            .await
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(out.exit_code, Some(0));
        assert!(!out.timed_out);
        assert!(!out.cancelled);
        assert!(streamed.contains("hello-setup"));
        assert!(streamed.contains("err-line"));
        assert!(out.tail.contains("hello-setup"));

        // Timeout terminates a long-running command cleanly.
        #[cfg(windows)]
        let slow_args = vec![
            "/d".to_string(),
            "/s".to_string(),
            "/c".to_string(),
            "\"ping -n 6 127.0.0.1 >nul\"".to_string(),
        ];
        #[cfg(not(windows))]
        let slow_args = vec!["-c".to_string(), "sleep 5".to_string()];

        let slow = spawn_worktree_setup(WorktreeSetupRequest {
            command: shell,
            args: slow_args,
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            env: None,
            windows_verbatim_arguments: verbatim,
            timeout_ms: 150,
            stop_grace_ms: Some(150),
            drain_ms: Some(100),
            tail_limit_bytes: Some(4096),
            stream_output: Some(false),
        })
        .await
        .unwrap();
        let mut slow_done = slow.inner.done_rx.clone();
        let slow_out = slow_done
            .wait_for(Option::is_some)
            .await
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(slow_out.exit_code, None);
        assert!(slow_out.timed_out);
    }

    #[tokio::test]
    async fn timeout_fires_even_when_stream_channel_is_backpressured() {
        #[cfg(windows)]
        let (shell, flood_args, verbatim) = (
            std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_string()),
            vec![
                "/d".to_string(),
                "/s".to_string(),
                "/c".to_string(),
                "\"for /L %i in (1,1,50000) do @echo backpressure-line-%i\"".to_string(),
            ],
            true,
        );
        #[cfg(not(windows))]
        let (shell, flood_args, verbatim) = (
            "/bin/sh".to_string(),
            vec![
                "-c".to_string(),
                "while :; do echo backpressure-line-0123456789abcdef; done".to_string(),
            ],
            false,
        );

        // Intentionally never drain `chunks` so the bounded mpsc channel fills up.
        let handle = spawn_worktree_setup(WorktreeSetupRequest {
            command: shell,
            args: flood_args,
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            env: None,
            windows_verbatim_arguments: verbatim,
            timeout_ms: 200,
            stop_grace_ms: Some(150),
            drain_ms: Some(100),
            tail_limit_bytes: Some(4096),
            stream_output: Some(true),
        })
        .await
        .unwrap();

        let mut done_rx = handle.inner.done_rx.clone();
        let out = tokio::time::timeout(Duration::from_secs(5), done_rx.wait_for(Option::is_some))
            .await
            .expect("backpressured setup must still time out promptly")
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(out.exit_code, None);
        assert!(out.timed_out);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_sigkills_sigterm_ignoring_child_after_shell_leader_exits() {
        let pid_file = std::env::temp_dir().join(format!(
            "kettu-setup-ignore-term-{}.pid",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&pid_file);
        let script = format!(
            "(trap '' TERM; sleep 30) & echo $! > '{}'; wait",
            pid_file.display()
        );

        let handle = spawn_worktree_setup(WorktreeSetupRequest {
            command: "/bin/sh".to_string(),
            args: vec!["-c".to_string(), script],
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            env: None,
            windows_verbatim_arguments: false,
            timeout_ms: 250,
            stop_grace_ms: Some(150),
            drain_ms: Some(100),
            tail_limit_bytes: Some(4096),
            stream_output: Some(false),
        })
        .await
        .unwrap();

        let mut done_rx = handle.inner.done_rx.clone();
        let out = tokio::time::timeout(Duration::from_secs(5), done_rx.wait_for(Option::is_some))
            .await
            .expect("setup timeout should finish")
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(out.exit_code, None);
        assert!(out.timed_out);

        let child_pid: libc::pid_t = std::fs::read_to_string(&pid_file)
            .expect("child pid recorded")
            .trim()
            .parse()
            .expect("numeric child pid");
        let _ = std::fs::remove_file(&pid_file);
        assert!(child_pid > 0);
        // Poll briefly for kernel teardown after SIGKILL; child must be dead.
        let mut alive = true;
        for _ in 0..20 {
            if unsafe { libc::kill(child_pid, 0) } != 0 {
                alive = false;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            !alive,
            "SIGTERM-ignoring descendant {child_pid} must be SIGKILLed when shell exits"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_normal_exit_preserves_started_background_process() {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };

        // Launch a short-lived helper and read its PID from our private stdout pipe.
        // The test only opens a wait handle and never signals an arbitrary PID.
        let handle = spawn_worktree_setup(WorktreeSetupRequest {
            command: "powershell.exe".to_owned(),
            args: vec![
                "-NoProfile".to_owned(),
                "-NonInteractive".to_owned(),
                "-Command".to_owned(),
                r#"$p = Start-Process -FilePath "$env:SystemRoot\System32\ping.exe" -ArgumentList '-n','4','127.0.0.1' -WindowStyle Hidden -PassThru; $p.Id"#.to_owned(),
            ],
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            env: None,
            windows_verbatim_arguments: false,
            timeout_ms: 10_000,
            stop_grace_ms: Some(200),
            drain_ms: Some(200),
            tail_limit_bytes: Some(4096),
            stream_output: Some(false),
        })
        .await
        .unwrap();

        let mut done_rx = handle.inner.done_rx.clone();
        let out = done_rx
            .wait_for(Option::is_some)
            .await
            .unwrap()
            .clone()
            .unwrap();
        drop(handle);

        assert_eq!(out.exit_code, Some(0));
        assert!(!out.timed_out);
        assert!(!out.cancelled);

        let bg_pid: u32 = out.tail.trim().parse().expect("numeric pid");
        let proc_handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, bg_pid) };
        assert!(
            !proc_handle.is_null(),
            "background process {bg_pid} should remain alive after normal setup exit"
        );
        let wait_rc = unsafe { WaitForSingleObject(proc_handle, 0) };
        unsafe {
            CloseHandle(proc_handle);
        }
        assert_eq!(
            wait_rc, WAIT_TIMEOUT,
            "background process {bg_pid} should still be running after normal setup exit"
        );
    }
}
