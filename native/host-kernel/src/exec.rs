//! Bounded commands for Git, related CLIs and host system probes.
//! Each invocation owns its cancellation channel, independent process tree,
//! per-stream byte limits, and deadline on the shared Tokio runtime.

use crate::process_status::{exit_signal, os_error_code};
use std::collections::BTreeMap;
use std::io;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use napi::bindgen_prelude::{Buffer, Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;
use tokio::time::Instant;

const KILL_REAP_GRACE: Duration = Duration::from_millis(1_000);
const READ_CHUNK_BYTES: usize = 16 * 1024;

/// Console tools normally use the OEM page. GUI tools may use the ANSI page.
/// Neither query needs a console window or a child process.
#[napi]
pub fn windows_code_pages() -> Vec<u32> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Globalization::{GetACP, GetOEMCP};
        // SAFETY: These take no arguments or handles and return numeric IDs.
        unsafe { vec![GetOEMCP(), GetACP()] }
    }
    #[cfg(not(windows))]
    Vec::new()
}

#[napi(object)]
pub struct ExecRequest {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub env: Option<BTreeMap<String, String>>,
    pub timeout_ms: u32,
    pub max_stdout_bytes: u32,
    pub max_stderr_bytes: u32,
}

#[napi(object, object_from_js = false, use_nullable = true)]
pub struct ExecOutput {
    pub code: Option<i32>,
    pub signal: Option<String>,
    pub stdout: Buffer,
    pub stderr: Buffer,
    pub max_buffer_exceeded: bool,
    pub timed_out: bool,
    pub spawned: bool,
    pub cancelled: bool,
    pub cwd_missing: bool,
    pub spawn_error_code: Option<String>,
    pub spawn_error_message: Option<String>,
}

impl ExecOutput {
    fn cancelled_before_spawn() -> Self {
        Self {
            code: None,
            signal: None,
            stdout: Buffer::from(Vec::new()),
            stderr: Buffer::from(Vec::new()),
            max_buffer_exceeded: false,
            timed_out: false,
            spawned: false,
            cancelled: true,
            cwd_missing: false,
            spawn_error_code: None,
            spawn_error_message: None,
        }
    }

    fn spawn_failed(code: &'static str, cwd_missing: bool) -> Self {
        // Never include command paths, arguments, working directories, or environment values.
        let message = if cwd_missing {
            "Working directory does not exist".to_string()
        } else {
            format!("Failed to spawn command ({code})")
        };
        Self {
            code: None,
            signal: None,
            stdout: Buffer::from(Vec::new()),
            stderr: Buffer::from(Vec::new()),
            max_buffer_exceeded: false,
            timed_out: false,
            spawned: false,
            cancelled: false,
            cwd_missing,
            spawn_error_code: Some(code.to_string()),
            spawn_error_message: Some(message),
        }
    }
}

#[napi]
pub struct ExecCancel {
    sender: Option<oneshot::Sender<()>>,
    receiver: Option<oneshot::Receiver<()>>,
}

#[napi]
impl ExecCancel {
    #[napi]
    pub fn cancel(&mut self) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(());
        }
    }

    #[napi]
    pub fn dispose(&mut self) {
        self.cancel();
        self.receiver.take();
    }

    #[napi]
    pub fn run<'env>(
        &mut self,
        env: &'env Env,
        request: ExecRequest,
    ) -> Result<PromiseRaw<'env, ExecOutput>> {
        let receiver = self
            .receiver
            .take()
            .ok_or_else(|| Error::from_reason("Command already used or disposed"))?;
        env.spawn_future(execute_command(request, receiver))
    }
}

#[napi]
pub fn create_exec_cancel() -> ExecCancel {
    let (sender, receiver) = oneshot::channel();
    ExecCancel {
        sender: Some(sender),
        receiver: Some(receiver),
    }
}

enum ReadOutcome {
    Continue,
    Eof,
    Exceeded,
}

struct StreamBuffer {
    bytes: Vec<u8>,
    limit: usize,
}

impl StreamBuffer {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
        }
    }

    fn append(&mut self, chunk: &[u8]) -> bool {
        let available = self.limit.saturating_sub(self.bytes.len());
        if chunk.len() > available {
            self.bytes.extend_from_slice(&chunk[..available]);
            return true;
        }
        self.bytes.extend_from_slice(chunk);
        false
    }

    async fn read(
        &mut self,
        pipe: &mut (impl AsyncRead + Unpin),
        buf: &mut [u8],
    ) -> Result<ReadOutcome> {
        loop {
            match pipe.read(buf).await {
                Ok(0) => return Ok(ReadOutcome::Eof),
                Ok(n) => {
                    if self.append(&buf[..n]) {
                        return Ok(ReadOutcome::Exceeded);
                    }
                    return Ok(ReadOutcome::Continue);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(Error::from_reason("Command output read failed")),
            }
        }
    }
}

struct ChildTreeGuard {
    child: Child,
    #[cfg(unix)]
    pid: Option<u32>,
    #[cfg(windows)]
    job: Option<crate::pty::windows_job::WindowsJobGroup>,
    reaped: bool,
}

impl ChildTreeGuard {
    fn new(
        child: Child,
        #[cfg(unix)] pid: Option<u32>,
        #[cfg(windows)] job: Option<crate::pty::windows_job::WindowsJobGroup>,
    ) -> Self {
        Self {
            child,
            #[cfg(unix)]
            pid,
            #[cfg(windows)]
            job,
            reaped: false,
        }
    }

    async fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait().await?;
        self.reaped = true;
        Ok(status)
    }

    fn terminate_tree(&mut self) {
        #[cfg(unix)]
        if !self.reaped {
            // Signal the dedicated process group while the leader is still unreaped
            // so the PID cannot have been reused by an unrelated process.
            if let Some(pid) = self.pid
                && let Ok(pgid) = libc::pid_t::try_from(pid)
                && pgid > 0
            {
                unsafe {
                    let _ = libc::kill(-pgid, libc::SIGKILL);
                    let _ = libc::kill(pgid, libc::SIGKILL);
                }
            }
            let _ = self.child.start_kill();
        }

        #[cfg(windows)]
        {
            let job_killed = self.job.as_ref().is_some_and(|job| job.terminate().is_ok());
            if !job_killed && !self.reaped {
                let _ = self.child.start_kill();
            }
        }

        #[cfg(not(any(unix, windows)))]
        if !self.reaped {
            let _ = self.child.start_kill();
        }
    }

    async fn terminate_and_reap(&mut self) -> Option<ExitStatus> {
        self.terminate_tree();
        if self.reaped {
            return None;
        }
        match tokio::time::timeout(KILL_REAP_GRACE, self.wait()).await {
            Ok(Ok(status)) => Some(status),
            Ok(Err(_)) | Err(_) => None,
        }
    }
}

impl Drop for ChildTreeGuard {
    fn drop(&mut self) {
        if !self.reaped {
            self.terminate_tree();
        }
    }
}

fn build_command(request: &ExecRequest) -> std::result::Result<Command, &'static str> {
    if request.command.is_empty() || request.command.contains(['\0', '\r', '\n']) {
        return Err("EINVAL");
    }
    // Rust can implicitly route batch files through cmd.exe on Windows.
    // The host's bounded command runner never invokes a shell for a script.
    #[cfg(windows)]
    if std::path::Path::new(&request.command)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
    {
        return Err("EINVAL");
    }
    for arg in &request.args {
        if arg.contains('\0') {
            return Err("EINVAL");
        }
    }
    if let Some(cwd) = &request.cwd
        && cwd.contains('\0')
    {
        return Err("EINVAL");
    }
    if let Some(env) = &request.env {
        for (name, value) in env {
            if name.is_empty() || name.contains(['\0', '=']) || value.contains('\0') {
                return Err("EINVAL");
            }
        }
    }

    let mut cmd = Command::new(&request.command);
    cmd.args(&request.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = &request.cwd {
        cmd.current_dir(cwd);
    }
    if let Some(env) = &request.env {
        cmd.env_clear().envs(env);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.as_std_mut().process_group(0);
    }
    #[cfg(windows)]
    cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    Ok(cmd)
}

async fn is_existing_dir(path: String) -> bool {
    tokio::task::spawn_blocking(move || std::fs::metadata(path).is_ok_and(|meta| meta.is_dir()))
        .await
        .unwrap_or(false)
}

pub(crate) async fn execute_command(
    request: ExecRequest,
    mut cancel: oneshot::Receiver<()>,
) -> Result<ExecOutput> {
    let Ok(mut cmd) = build_command(&request) else {
        return Ok(ExecOutput::spawn_failed("EINVAL", false));
    };
    if !matches!(cancel.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
        return Ok(ExecOutput::cancelled_before_spawn());
    }
    if request.cwd.as_deref() == Some("") {
        return Ok(ExecOutput::spawn_failed("ENOENT", true));
    }

    let child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            let code = os_error_code(&err);
            let cwd_missing = if matches!(code, "ENOENT" | "ENOTDIR") {
                match request.cwd {
                    Some(cwd) => !is_existing_dir(cwd).await,
                    None => false,
                }
            } else {
                false
            };
            return Ok(ExecOutput::spawn_failed(code, cwd_missing));
        }
    };

    #[cfg(unix)]
    let pid = child.id();
    #[cfg(windows)]
    let mut child = child;
    #[cfg(windows)]
    let job = match crate::pty::windows_job::WindowsJobGroup::for_child(&mut child) {
        Ok(job) => job,
        Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(KILL_REAP_GRACE, child.wait()).await;
            return Err(Error::from_reason("Cannot supervise command"));
        }
    };

    let mut guard = ChildTreeGuard::new(
        child,
        #[cfg(unix)]
        pid,
        #[cfg(windows)]
        job,
    );
    let (Some(mut stdout), Some(mut stderr)) =
        (guard.child.stdout.take(), guard.child.stderr.take())
    else {
        guard.terminate_and_reap().await;
        return Err(Error::from_reason("Cannot attach command output"));
    };

    // Reuse one allocation per pipe across reads without inflating nested futures.
    let mut stdout_scratch = vec![0; READ_CHUNK_BYTES];
    let mut stderr_scratch = vec![0; READ_CHUNK_BYTES];
    let mut stdout_buf = StreamBuffer::new(request.max_stdout_bytes as usize);
    let mut stderr_buf = StreamBuffer::new(request.max_stderr_bytes as usize);
    let (mut reading_stdout, mut reading_stderr) = (true, true);
    let (mut timed_out, mut cancelled, mut max_buffer_exceeded) = (false, false, false);
    let mut status = None;
    let deadline = Instant::now() + Duration::from_millis(u64::from(request.timeout_ms));
    let sleep = tokio::time::sleep_until(deadline);
    tokio::pin!(sleep);

    while status.is_none() || reading_stdout || reading_stderr {
        tokio::select! {
            _ = &mut cancel => {
                cancelled = true;
                break;
            }
            _ = &mut sleep => {
                timed_out = true;
                break;
            }
            // Keep the leader unreaped until the pipes close. A descendant
            // can retain them after the command exits, and on Unix the
            // process group must still be ours when cancellation arrives.
            exit = guard.wait(), if !reading_stdout && !reading_stderr => {
                status = Some(exit.map_err(|_| Error::from_reason("Command process wait failed"))?);
            }
            next = stdout_buf.read(&mut stdout, &mut stdout_scratch), if reading_stdout => {
                match next? {
                    ReadOutcome::Continue => {}
                    ReadOutcome::Eof => reading_stdout = false,
                    ReadOutcome::Exceeded => {
                        max_buffer_exceeded = true;
                        break;
                    }
                }
            }
            next = stderr_buf.read(&mut stderr, &mut stderr_scratch), if reading_stderr => {
                match next? {
                    ReadOutcome::Continue => {}
                    ReadOutcome::Eof => reading_stderr = false,
                    ReadOutcome::Exceeded => {
                        max_buffer_exceeded = true;
                        break;
                    }
                }
            }
        }
    }

    drop(stdout);
    drop(stderr);

    if (cancelled || timed_out || max_buffer_exceeded)
        && let Some(exit) = guard.terminate_and_reap().await
    {
        status = Some(exit);
    }

    Ok(ExecOutput {
        code: if cancelled || timed_out || max_buffer_exceeded {
            None
        } else {
            status.as_ref().and_then(ExitStatus::code)
        },
        signal: status.as_ref().and_then(exit_signal),
        stdout: Buffer::from(stdout_buf.bytes),
        stderr: Buffer::from(stderr_buf.bytes),
        max_buffer_exceeded,
        timed_out,
        spawned: true,
        cancelled,
        cwd_missing: false,
        spawn_error_code: None,
        spawn_error_message: None,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    struct TempFile(PathBuf);

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn sample_request(command: &str) -> ExecRequest {
        ExecRequest {
            command: command.to_string(),
            args: Vec::new(),
            cwd: None,
            env: None,
            timeout_ms: 5_000,
            max_stdout_bytes: 1024,
            max_stderr_bytes: 1024,
        }
    }

    #[test]
    fn stream_buffer_enforces_exact_byte_limit_and_keeps_partial_output() {
        let mut out = StreamBuffer::new(5);
        assert!(!out.append(b"hel"));
        assert!(!out.append(b"lo"));
        assert_eq!(out.bytes, b"hello");

        assert!(out.append(b"!"));
        assert_eq!(out.bytes, b"hello");

        let mut single = StreamBuffer::new(5);
        assert!(single.append(b"hello world"));
        assert_eq!(single.bytes, b"hello");

        let mut zero = StreamBuffer::new(0);
        assert!(!zero.append(b""));
        assert!(zero.append(b"x"));
        assert!(zero.bytes.is_empty());
    }

    #[test]
    fn validate_request_rejects_invalid_inputs_and_allows_large_arg_lists() {
        assert_eq!(build_command(&sample_request("")).err(), Some("EINVAL"));
        assert_eq!(
            build_command(&sample_request("git\nstatus")).err(),
            Some("EINVAL")
        );

        #[cfg(windows)]
        for script in ["git.cmd", "tool.BAT"] {
            assert_eq!(build_command(&sample_request(script)).err(), Some("EINVAL"));
        }
        let mut nul_arg = sample_request("git");
        nul_arg.args = vec!["secret\0arg".into()];
        assert_eq!(build_command(&nul_arg).err(), Some("EINVAL"));

        let mut nul_cwd = sample_request("git");
        nul_cwd.cwd = Some("/tmp/bad\0dir".into());
        assert_eq!(build_command(&nul_cwd).err(), Some("EINVAL"));

        let mut bad_env = sample_request("git");
        bad_env.env = Some(BTreeMap::from([("A=B".into(), "secret-token".into())]));
        assert_eq!(build_command(&bad_env).err(), Some("EINVAL"));

        let mut many_args = sample_request("git");
        many_args.args = (0..1500).map(|i| format!("file-{i}.ts")).collect();
        assert!(build_command(&many_args).is_ok());
    }

    #[test]
    fn spawn_errors_are_controlled_and_never_echo_paths() {
        let missing = ExecOutput::spawn_failed("ENOENT", false);
        assert!(!missing.spawned);
        assert!(!missing.cwd_missing);
        assert_eq!(missing.spawn_error_code.as_deref(), Some("ENOENT"));
        assert_eq!(
            missing.spawn_error_message.as_deref(),
            Some("Failed to spawn command (ENOENT)")
        );

        let cwd = ExecOutput::spawn_failed("ENOTDIR", true);
        assert!(!cwd.spawned);
        assert!(cwd.cwd_missing);
        assert_eq!(
            cwd.spawn_error_message.as_deref(),
            Some("Working directory does not exist")
        );
    }

    #[test]
    fn cancellation_handles_are_independent_and_dispose_releases_sender() {
        let mut a = create_exec_cancel();
        let mut b = create_exec_cancel();
        let mut first = a.receiver.take().unwrap();
        let mut second = b.receiver.take().unwrap();
        a.dispose();
        assert_eq!(first.try_recv(), Ok(()));
        assert_eq!(second.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        drop(b);
        assert_eq!(second.try_recv(), Err(oneshot::error::TryRecvError::Closed));
    }

    #[tokio::test]
    async fn execute_command_skips_spawn_when_pre_cancelled() {
        let mut state = create_exec_cancel();
        state.cancel();
        let req = sample_request("nonexistent-kettu-git");
        let out = execute_command(req, state.receiver.take().unwrap())
            .await
            .unwrap();
        assert!(!out.spawned);
        assert!(out.cancelled);
        assert!(out.spawn_error_code.is_none());
    }

    #[tokio::test]
    async fn execute_command_classifies_missing_binary_and_missing_cwd() {
        let mut missing_bin = sample_request("nonexistent-kettu-git-binary-9f2a1b");
        missing_bin.cwd = Some(std::env::temp_dir().to_string_lossy().into_owned());
        let (_cancel_a, rx_a) = oneshot::channel();
        let out_bin = execute_command(missing_bin, rx_a).await.unwrap();
        assert!(!out_bin.spawned);
        assert!(!out_bin.cwd_missing);
        assert_eq!(out_bin.spawn_error_code.as_deref(), Some("ENOENT"));

        let exe = std::env::current_exe().unwrap();
        let dir_name = format!("kettu-missing-cwd-{}-9f2a1b", std::process::id());
        let missing_dir = std::env::temp_dir().join(dir_name);
        let mut missing_cwd = sample_request(&exe.to_string_lossy());
        missing_cwd.cwd = Some(missing_dir.to_string_lossy().into_owned());
        let (_cancel_b, rx_b) = oneshot::channel();
        let out_cwd = execute_command(missing_cwd, rx_b).await.unwrap();
        assert!(!out_cwd.spawned);
        assert!(out_cwd.cwd_missing);
        assert!(matches!(
            out_cwd.spawn_error_code.as_deref(),
            Some("ENOENT" | "ENOTDIR")
        ));

        let mut empty_cwd = sample_request(&exe.to_string_lossy());
        empty_cwd.cwd = Some(String::new());
        let (_cancel_c, rx_c) = oneshot::channel();
        let out_empty = execute_command(empty_cwd, rx_c).await.unwrap();
        assert!(!out_empty.spawned);
        assert!(out_empty.cwd_missing);
        assert_eq!(out_empty.spawn_error_code.as_deref(), Some("ENOENT"));
    }

    #[tokio::test]
    async fn execute_command_classifies_unexecutable_file() {
        let temp_dir = std::env::temp_dir();
        let path = temp_dir.join(format!("kettu-nonexec-{}.bin", std::process::id()));
        std::fs::write(&path, b"not an executable\n").unwrap();
        let _cleanup = TempFile(path.clone());

        let mut req = sample_request(&path.to_string_lossy());
        req.cwd = Some(temp_dir.to_string_lossy().into_owned());
        let (_cancel, rx) = oneshot::channel();
        let out = execute_command(req, rx).await.unwrap();
        assert!(!out.spawned);
        assert!(!out.cwd_missing);
        assert!(matches!(
            out.spawn_error_code.as_deref(),
            Some("EACCES" | "ENOEXEC" | "EPERM")
        ));
    }

    #[test]
    fn types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<ExecRequest>();
        assert_send::<ExecOutput>();
        assert_send::<ExecCancel>();
    }
}
