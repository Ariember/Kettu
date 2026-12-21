//! Managed system SSH commands. Each invocation owns its cancellation channel,
//! output limits and deadline on the shared Tokio runtime.

use std::collections::BTreeMap;
use std::io;
use std::process::ExitStatus;
use std::time::Duration;

use crate::ssh::ssh_client;
use napi::bindgen_prelude::{Buffer, Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::oneshot;
use tokio::time::Instant;

const DEFAULT_MASTER_FD_GRACE_MS: u32 = 250;
const MAX_MASTER_FD_GRACE_MS: u32 = 30_000;
const KILL_REAP_GRACE: Duration = Duration::from_millis(150);
const READ_CHUNK_BYTES: usize = 8 * 1024;

#[napi(object)]
pub struct SshCommandRequest {
    pub command: String,
    pub args: Vec<String>,
    pub env: Option<BTreeMap<String, String>>,
    pub timeout_ms: u32,
    pub max_stdout_bytes: u32,
    pub max_stderr_bytes: u32,
    pub master_fd_grace_ms: Option<u32>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
pub struct SshCommandOutput {
    pub code: Option<i32>,
    pub signal: Option<String>,
    pub stdout: Buffer,
    pub stderr: Buffer,
    pub truncated: bool,
    pub timed_out: bool,
    pub spawned: bool,
    pub cancelled: bool,
    pub spawn_error_code: Option<String>,
    pub spawn_error_message: Option<String>,
}

impl SshCommandOutput {
    fn cancelled_before_spawn() -> Self {
        Self {
            code: None,
            signal: None,
            stdout: Buffer::from(Vec::new()),
            stderr: Buffer::from(Vec::new()),
            truncated: false,
            timed_out: false,
            spawned: false,
            cancelled: true,
            spawn_error_code: None,
            spawn_error_message: None,
        }
    }

    fn spawn_failed_code(code: &'static str) -> Self {
        // Never include command paths, arguments, or environment values in errors.
        Self {
            code: None,
            signal: None,
            stdout: Buffer::from(Vec::new()),
            stderr: Buffer::from(Vec::new()),
            truncated: false,
            timed_out: false,
            spawned: false,
            cancelled: false,
            spawn_error_code: Some(code.to_string()),
            spawn_error_message: Some(format!("Failed to spawn SSH command ({code})")),
        }
    }

    fn spawn_failed(err: &io::Error) -> Self {
        Self::spawn_failed_code(os_error_code(err))
    }
}

#[napi]
pub struct SshCommandCancel {
    sender: Option<oneshot::Sender<()>>,
    receiver: Option<oneshot::Receiver<()>>,
}

#[napi]
impl SshCommandCancel {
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
        request: SshCommandRequest,
    ) -> Result<PromiseRaw<'env, SshCommandOutput>> {
        let receiver = self
            .receiver
            .take()
            .ok_or_else(|| Error::from_reason("SSH command already used or disposed"))?;
        env.spawn_future(execute_command(request, receiver))
    }
}

#[napi]
pub fn create_ssh_command_cancel() -> SshCommandCancel {
    let (sender, receiver) = oneshot::channel();
    SshCommandCancel {
        sender: Some(sender),
        receiver: Some(receiver),
    }
}

struct BoundedOutput {
    bytes: Vec<u8>,
    limit: usize,
    truncated: bool,
}

impl BoundedOutput {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
            truncated: false,
        }
    }

    fn append(&mut self, chunk: &[u8]) {
        let available = self.limit - self.bytes.len();
        self.bytes
            .extend_from_slice(&chunk[..available.min(chunk.len())]);
        self.truncated |= chunk.len() > available;
    }

    async fn read(&mut self, pipe: &mut (impl AsyncRead + Unpin)) -> Result<bool> {
        let mut buf = [0; READ_CHUNK_BYTES];
        let n = pipe
            .read(&mut buf)
            .await
            .map_err(|_| Error::from_reason("SSH command output read failed"))?;
        self.append(&buf[..n]);
        Ok(n > 0)
    }
}

async fn execute_command(
    request: SshCommandRequest,
    mut cancel: oneshot::Receiver<()>,
) -> Result<SshCommandOutput> {
    let Ok(mut cmd) = ssh_client(&request.command, &request.args, request.env.as_ref()) else {
        return Ok(SshCommandOutput::spawn_failed_code("EINVAL"));
    };
    if !matches!(cancel.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
        return Ok(SshCommandOutput::cancelled_before_spawn());
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => return Ok(SshCommandOutput::spawn_failed(&err)),
    };
    #[cfg(windows)]
    let _job = crate::ssh::ssh_job(&mut child)
        .map_err(|_| Error::from_reason("Cannot supervise SSH command"))?;
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(Error::from_reason("Cannot attach SSH command output"));
    };
    let mut output = BoundedOutput::new(request.max_stdout_bytes as usize);
    let mut diagnostics = BoundedOutput::new(request.max_stderr_bytes as usize);
    let (mut reading_stdout, mut reading_stderr) = (true, true);
    let (mut timed_out, mut cancelled) = (false, false);
    let mut status = None;
    let mut deadline = Instant::now() + Duration::from_millis(request.timeout_ms.into());
    let grace = request
        .master_fd_grace_ms
        .unwrap_or(DEFAULT_MASTER_FD_GRACE_MS)
        .min(MAX_MASTER_FD_GRACE_MS);

    // Read both pipes while waiting. A ControlPersist master may inherit them,
    // so waiting for EOF after a successful exit also needs a deadline.
    while status.is_none() || reading_stdout || reading_stderr {
        tokio::select! {
            _ = &mut cancel => {
                cancelled = true;
                break;
            }
            _ = tokio::time::sleep_until(deadline) => {
                timed_out = status.is_none();
                break;
            }
            exit = child.wait(), if status.is_none() => {
                status = Some(exit.map_err(|_| Error::from_reason("SSH process wait failed"))?);
                deadline = Instant::now() + Duration::from_millis(grace.into());
            }
            next = output.read(&mut stdout), if reading_stdout => reading_stdout = next?,
            next = diagnostics.read(&mut stderr), if reading_stderr => reading_stderr = next?,
        }
    }
    if status.is_none() {
        // Terminate this client only. On Unix a shared master can serve other clients.
        child
            .start_kill()
            .map_err(|_| Error::from_reason("SSH process termination failed"))?;
        if let Ok(exit) = tokio::time::timeout(KILL_REAP_GRACE, child.wait()).await {
            status = Some(exit.map_err(|_| Error::from_reason("SSH process wait failed"))?);
        }
    }

    Ok(SshCommandOutput {
        code: if cancelled || timed_out {
            None
        } else {
            status.as_ref().and_then(ExitStatus::code)
        },
        signal: status.as_ref().and_then(exit_signal),
        stdout: Buffer::from(output.bytes),
        stderr: Buffer::from(diagnostics.bytes),
        truncated: output.truncated || diagnostics.truncated,
        timed_out,
        spawned: true,
        cancelled,
        spawn_error_code: None,
        spawn_error_message: None,
    })
}

fn common_error_code(err: &io::Error) -> &'static str {
    match err.kind() {
        io::ErrorKind::NotFound => "ENOENT",
        io::ErrorKind::PermissionDenied => "EACCES",
        io::ErrorKind::InvalidInput => "EINVAL",
        io::ErrorKind::OutOfMemory => "ENOMEM",
        io::ErrorKind::WouldBlock => "EAGAIN",
        io::ErrorKind::NotADirectory => "ENOTDIR",
        io::ErrorKind::IsADirectory => "EISDIR",
        io::ErrorKind::ResourceBusy => "EBUSY",
        io::ErrorKind::ExecutableFileBusy => "ETXTBSY",
        _ => "EIO",
    }
}

#[cfg(not(unix))]
fn exit_signal(_status: &ExitStatus) -> Option<String> {
    None
}

#[cfg(windows)]
fn os_error_code(err: &io::Error) -> &'static str {
    match err.raw_os_error() {
        Some(2 | 3) => "ENOENT",
        Some(5) => "EACCES",
        Some(8 | 14) => "ENOMEM",
        Some(193) => "ENOEXEC",
        Some(206) => "ENAMETOOLONG",
        _ => common_error_code(err),
    }
}

#[cfg(unix)]
fn exit_signal(status: &ExitStatus) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    let sig = status.signal()?;
    let name = match sig {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGTRAP => "SIGTRAP",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGUSR1 => "SIGUSR1",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGUSR2 => "SIGUSR2",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        libc::SIGCHLD => "SIGCHLD",
        libc::SIGCONT => "SIGCONT",
        libc::SIGSTOP => "SIGSTOP",
        libc::SIGTSTP => "SIGTSTP",
        libc::SIGTTIN => "SIGTTIN",
        libc::SIGTTOU => "SIGTTOU",
        libc::SIGURG => "SIGURG",
        libc::SIGXCPU => "SIGXCPU",
        libc::SIGXFSZ => "SIGXFSZ",
        libc::SIGVTALRM => "SIGVTALRM",
        libc::SIGPROF => "SIGPROF",
        libc::SIGSYS => "SIGSYS",
        other => return Some(format!("SIG{other}")),
    };
    Some(name.to_string())
}

#[cfg(unix)]
fn os_error_code(err: &io::Error) -> &'static str {
    match err.raw_os_error() {
        Some(libc::ENOENT) => "ENOENT",
        Some(libc::EACCES) => "EACCES",
        Some(libc::EPERM) => "EPERM",
        Some(libc::ENOEXEC) => "ENOEXEC",
        Some(libc::ENOTDIR) => "ENOTDIR",
        Some(libc::EISDIR) => "EISDIR",
        Some(libc::E2BIG) => "E2BIG",
        Some(libc::EMFILE) => "EMFILE",
        Some(libc::ENFILE) => "ENFILE",
        Some(libc::ENOMEM) => "ENOMEM",
        Some(libc::EAGAIN) => "EAGAIN",
        Some(libc::ELOOP) => "ELOOP",
        Some(libc::ENAMETOOLONG) => "ENAMETOOLONG",
        Some(libc::EINVAL) => "EINVAL",
        Some(libc::EBUSY) => "EBUSY",
        Some(libc::ETXTBSY) => "ETXTBSY",
        _ => common_error_code(err),
    }
}

#[cfg(not(any(unix, windows)))]
fn os_error_code(err: &io::Error) -> &'static str {
    common_error_code(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validate_request(request: &SshCommandRequest) -> std::result::Result<(), &'static str> {
        ssh_client(&request.command, &request.args, request.env.as_ref())
            .map(|_| ())
            .map_err(|_| "EINVAL")
    }

    fn sample_request(command: &str) -> SshCommandRequest {
        SshCommandRequest {
            command: command.to_string(),
            args: Vec::new(),
            env: None,
            timeout_ms: 5_000,
            max_stdout_bytes: 1024,
            max_stderr_bytes: 1024,
            master_fd_grace_ms: Some(50),
        }
    }

    #[test]
    fn bounded_output_tracks_exact_limit_and_truncation() {
        let mut out = BoundedOutput::new(5);
        out.append(b"hel");
        out.append(b"lo");
        assert!(!out.truncated);
        assert_eq!(out.bytes, b"hello");

        out.append(b"!");
        assert!(out.truncated);
        assert_eq!(out.bytes, b"hello");

        let mut zero = BoundedOutput::new(0);
        zero.append(b"");
        assert!(!zero.truncated);
        zero.append(b"x");
        assert!(zero.truncated);
        assert!(zero.bytes.is_empty());
    }

    #[test]
    fn validate_request_rejects_invalid_inputs_without_leaking() {
        assert_eq!(validate_request(&sample_request("")), Err("EINVAL"));
        assert_eq!(validate_request(&sample_request("ssh\n-V")), Err("EINVAL"));

        let mut multiline = sample_request("ssh");
        multiline.args = vec!["--".into(), "host".into(), "echo a\necho b".into()];
        assert!(validate_request(&multiline).is_ok());

        let mut nul_arg = sample_request("ssh");
        nul_arg.args = vec!["secret\0arg".into()];
        assert_eq!(validate_request(&nul_arg), Err("EINVAL"));

        let mut bad_env = sample_request("ssh");
        bad_env.env = Some(BTreeMap::from([("A=B".into(), "secret-token".into())]));
        assert_eq!(validate_request(&bad_env), Err("EINVAL"));
    }

    #[test]
    fn spawn_errors_preserve_codes_without_leaking_paths() {
        let err = io::Error::new(io::ErrorKind::NotFound, "/private/key/ssh missing");
        let out = SshCommandOutput::spawn_failed(&err);
        assert!(!out.spawned);
        assert_eq!(out.spawn_error_code.as_deref(), Some("ENOENT"));
        let msg = out.spawn_error_message.as_deref().unwrap_or("");
        assert!(msg.contains("ENOENT"));
        assert!(!msg.contains("private"));
    }

    #[test]
    fn cancellation_handles_are_independent_and_dispose_releases_the_sender() {
        let mut a = create_ssh_command_cancel();
        let mut b = create_ssh_command_cancel();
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
        let mut state = create_ssh_command_cancel();
        state.cancel();
        let req = sample_request("nonexistent-kettu-ssh");
        let out = execute_command(req, state.receiver.take().unwrap())
            .await
            .unwrap();
        assert!(!out.spawned);
        assert!(out.cancelled);
        assert!(out.spawn_error_code.is_none());
    }

    #[tokio::test]
    async fn execute_command_reports_enoent_for_missing_binary() {
        let req = sample_request("nonexistent-kettu-ssh-binary-9f2a1b");
        let (_cancel, receiver) = oneshot::channel();
        let out = execute_command(req, receiver).await.unwrap();
        assert!(!out.spawned);
        assert!(!out.cancelled);
        assert_eq!(out.spawn_error_code.as_deref(), Some("ENOENT"));
    }

    #[test]
    fn types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<SshCommandRequest>();
        assert_send::<SshCommandOutput>();
        assert_send::<SshCommandCancel>();
    }
}
