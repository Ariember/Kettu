//! Managed system `ssh` subprocesses for Kettu's native host kernel.
//!
//! Runs `ssh -W` tunnels and remote setup/transfer commands on Tokio's async
//! runtime with `tokio::process::Command` (`kill_on_drop`), pull-based stdout
//! backpressure, Promise-based stdin backpressure, bounded stderr tail
//! retention, hidden Windows console creation, and bounded exit draining so
//! closing, aborting, or a lingering `ControlPersist` FD never leaks tasks.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use napi::bindgen_prelude::{Buffer, Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex as AsyncMutex, watch};

const MAX_ARGS: usize = 1024;
const STDOUT_CHUNK_BYTES: usize = 16 * 1024;
const STDERR_CHUNK_BYTES: usize = 8 * 1024;
const MIN_STDERR_BYTES: usize = 4 * 1024;
const DEFAULT_STDERR_BYTES: usize = 256 * 1024;
const MAX_STDERR_BYTES: usize = 1024 * 1024;
const DEFAULT_EXIT_DRAIN_MS: u32 = 1_000;
const MAX_EXIT_DRAIN_MS: u32 = 30_000;

pub(crate) fn ssh_client(
    command: &str,
    args: &[String],
    env: Option<&BTreeMap<String, String>>,
) -> std::result::Result<Command, &'static str> {
    validate_command(command)?;
    validate_args(args)?;
    let mut client = Command::new(command);
    client
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(env) = env {
        validate_env(env)?;
        client.env_clear().envs(env);
    }
    #[cfg(windows)]
    client.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    Ok(client)
}

#[cfg(windows)]
pub(crate) fn ssh_job(
    child: &mut tokio::process::Child,
) -> io::Result<Option<crate::pty::windows_job::WindowsJobGroup>> {
    use crate::pty::windows_job::WindowsJobGroup;
    let job = WindowsJobGroup::create()?;
    let handle = child
        .raw_handle()
        .ok_or_else(|| io::Error::other("Missing SSH process handle"))?;
    match job.assign_process(handle) {
        Ok(()) => Ok(Some(job)),
        // Short commands can exit before the host has assigned them.
        Err(_) if child.try_wait()?.is_some() => Ok(None),
        Err(err) => Err(err),
    }
}

#[derive(Clone)]
#[napi(object, object_from_js = false, use_nullable = true)]
pub struct SshExitStatus {
    pub code: Option<i32>,
    pub stderr: String,
}

#[napi]
pub async fn spawn_ssh(
    command: String,
    args: Vec<String>,
    env: Option<BTreeMap<String, String>>,
    purpose: String,
    max_stderr_bytes: Option<u32>,
    exit_drain_ms: Option<u32>,
) -> Result<NativeSshProcess> {
    let mut cmd = ssh_client(&command, &args, env.as_ref()).map_err(Error::from_reason)?;
    validate_ssh_forward_args(&args, &purpose).map_err(Error::from_reason)?;
    let max_stderr = max_stderr_bytes
        .map_or(DEFAULT_STDERR_BYTES, |limit| limit as usize)
        .clamp(MIN_STDERR_BYTES, MAX_STDERR_BYTES);
    let exit_drain = Duration::from_millis(u64::from(
        exit_drain_ms
            .unwrap_or(DEFAULT_EXIT_DRAIN_MS)
            .min(MAX_EXIT_DRAIN_MS),
    ));

    let mut child = cmd
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|err| Error::from_reason(format_spawn_error(&err)))?;
    #[cfg(windows)]
    let job = ssh_job(&mut child).map_err(|err| Error::from_reason(format_spawn_error(&err)))?;
    let pid = child.id().unwrap_or(0);
    let (Some(stdin), Some(stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let _ = child.kill().await;
        return Err(Error::from_reason(
            "EIO: Failed to attach SSH standard pipes",
        ));
    };

    let (cancel_tx, mut kill_rx) = watch::channel(false);
    let (exited_tx, exited_rx) = watch::channel(false);
    let (done_tx, done_rx) = watch::channel(None);
    let stderr_tail = Arc::new(StdMutex::new(TailBuffer::new(max_stderr)));

    let stderr_buf = Arc::clone(&stderr_tail);
    let mut stderr_task = tokio::spawn(async move {
        let mut chunk = vec![0u8; STDERR_CHUNK_BYTES];
        loop {
            match stderr.read(&mut chunk).await {
                Ok(0) => return Ok(()),
                Ok(n) => stderr_buf
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(&chunk[..n]),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err("SSH diagnostics read failed"),
            }
        }
    });

    let stderr_final = Arc::clone(&stderr_tail);
    tokio::spawn(async move {
        #[cfg(windows)]
        let _job = job;
        let mut code = tokio::select! {
            res = child.wait() => res.map(|s| s.code()).map_err(|_| "SSH process wait failed"),
            _ = wait_true(&mut kill_rx) => {
                child.kill().await.map(|_| None).map_err(|_| "SSH termination failed")
            }
        };
        exited_tx.send_replace(true);
        // The master may keep a copy of stderr after the client has exited.
        if *kill_rx.borrow() {
            stderr_task.abort();
        } else {
            match tokio::time::timeout(exit_drain, &mut stderr_task).await {
                Err(_) => stderr_task.abort(),
                Ok(Ok(Ok(()))) => {}
                Ok(_) => code = Err("SSH diagnostics read failed"),
            }
        }
        let result = code.map(|code| SshExitStatus {
            code,
            stderr: stderr_final
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .to_utf8_string(),
        });
        done_tx.send_replace(Some(result));
    });

    Ok(NativeSshProcess {
        pid,
        inner: Arc::new(SshInner {
            stdin: AsyncMutex::new(Some(stdin)),
            stdout: AsyncMutex::new(Some(stdout)),
            stderr_tail,
            cancel_tx,
            exited_rx,
            done_rx,
            exit_drain,
        }),
    })
}

struct SshInner {
    stdin: AsyncMutex<Option<ChildStdin>>,
    stdout: AsyncMutex<Option<ChildStdout>>,
    stderr_tail: Arc<StdMutex<TailBuffer>>,
    cancel_tx: watch::Sender<bool>,
    exited_rx: watch::Receiver<bool>,
    done_rx: watch::Receiver<Option<std::result::Result<SshExitStatus, &'static str>>>,
    exit_drain: Duration,
}

impl SshInner {
    async fn read(&self) -> Result<Option<Buffer>> {
        let mut guard = self.stdout.lock().await;
        let Some(stdout) = guard.as_mut() else {
            return Ok(None);
        };
        let mut cancel = self.cancel_tx.subscribe();
        let mut exited = self.exited_rx.clone();
        let mut buf = vec![0u8; STDOUT_CHUNK_BYTES];
        let n = tokio::select! {
            biased;
            _ = wait_true(&mut cancel) => 0,
            result = stdout.read(&mut buf) => result.map_err(|_| Error::from_reason("SSH output read failed"))?,
            _ = async {
                wait_true(&mut exited).await;
                tokio::time::sleep(self.exit_drain).await;
            } => 0,
        };
        if n == 0 {
            *guard = None;
            return Ok(None);
        }
        buf.truncate(n);
        Ok(Some(Buffer::from(buf)))
    }

    async fn write(&self, bytes: Vec<u8>) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let mut guard = self.stdin.lock().await;
        let Some(stdin) = guard.as_mut() else {
            return Err(Error::from_reason("EPIPE: SSH stdin pipe closed"));
        };
        if *self.cancel_tx.borrow() || *self.exited_rx.borrow() {
            *guard = None;
            return Err(Error::from_reason("EPIPE: SSH stdin pipe closed"));
        }

        let mut cancel_rx = self.cancel_tx.subscribe();
        let mut exited_rx = self.exited_rx.clone();
        let result = tokio::select! {
            biased;
            res = stdin.write_all(&bytes) => Some(res),
            _ = wait_true(&mut cancel_rx) => None,
            _ = wait_true(&mut exited_rx) => None,
        };
        match result {
            Some(Ok(())) => Ok(()),
            _ => {
                *guard = None;
                Err(Error::from_reason("EPIPE: SSH stdin pipe closed"))
            }
        }
    }

    async fn end_stdin(&self) {
        let mut guard = self.stdin.lock().await;
        if let Some(mut stdin) = guard.take() {
            let _ = stdin.shutdown().await;
        }
    }

    fn stderr_tail(&self) -> String {
        self.stderr_tail
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .to_utf8_string()
    }

    async fn wait(&self) -> Result<SshExitStatus> {
        let mut rx = self.done_rx.clone();
        rx.wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|guard| guard.clone())
            .unwrap_or(Err("SSH process supervisor stopped"))
            .map_err(Error::from_reason)
    }

    fn kill(&self) {
        self.cancel_tx.send_replace(true);
    }
}

#[napi]
pub struct NativeSshProcess {
    pid: u32,
    inner: Arc<SshInner>,
}

#[napi]
impl NativeSshProcess {
    #[napi(getter)]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    #[napi]
    pub fn read<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, Option<Buffer>>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.read().await })
    }

    #[napi]
    pub fn write<'env>(&self, env: &'env Env, data: Buffer) -> Result<PromiseRaw<'env, ()>> {
        let bytes = data.as_ref().to_vec();
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.write(bytes).await })
    }

    #[napi]
    pub fn end_stdin<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move {
            inner.end_stdin().await;
            Ok(())
        })
    }

    #[napi]
    pub fn stderr_tail(&self) -> String {
        self.inner.stderr_tail()
    }

    #[napi]
    pub fn wait<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, SshExitStatus>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.wait().await })
    }

    #[napi]
    pub fn kill(&self) {
        self.inner.kill();
    }
}

impl Drop for NativeSshProcess {
    fn drop(&mut self) {
        self.inner.kill();
    }
}

async fn wait_true(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|value| *value).await;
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

    fn push(&mut self, data: &[u8]) {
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

    fn to_utf8_string(&self) -> String {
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

fn validate_command(command: &str) -> std::result::Result<(), &'static str> {
    if command.is_empty() || command.contains(['\0', '\r', '\n']) {
        return Err("EINVAL: Invalid SSH executable");
    }
    Ok(())
}

fn validate_args(args: &[String]) -> std::result::Result<(), &'static str> {
    if args.len() > MAX_ARGS {
        return Err("EINVAL: Too many SSH arguments");
    }
    for arg in args {
        if arg.contains('\0') {
            return Err("EINVAL: SSH argument contains a NUL byte");
        }
    }
    Ok(())
}

fn validate_env(env: &BTreeMap<String, String>) -> std::result::Result<(), &'static str> {
    for (name, value) in env {
        if name.is_empty() || name.contains(['\0', '=']) || value.contains('\0') {
            return Err("EINVAL: Invalid SSH environment entry");
        }
    }
    Ok(())
}

fn is_loopback_forward_target(target: &str, managed: bool) -> bool {
    let port_str = if let Some(rest) = target.strip_prefix("127.0.0.1:") {
        rest
    } else if let Some(rest) = target.strip_prefix("[::1]:") {
        rest
    } else if managed && let Some(rest) = target.strip_prefix("localhost:") {
        rest
    } else {
        return false;
    };
    if port_str.is_empty() || port_str.starts_with('0') {
        return false;
    }
    if !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    port_str.parse::<u16>().is_ok_and(|port| port >= 1)
}

fn ssh_option_takes_value(flag: &str) -> bool {
    matches!(
        flag,
        "-B" | "-b"
            | "-c"
            | "-D"
            | "-E"
            | "-e"
            | "-F"
            | "-I"
            | "-i"
            | "-J"
            | "-L"
            | "-l"
            | "-m"
            | "-O"
            | "-o"
            | "-P"
            | "-p"
            | "-Q"
            | "-R"
            | "-S"
            | "-w"
    )
}

fn validate_ssh_forward_args(
    args: &[String],
    purpose: &str,
) -> std::result::Result<(), &'static str> {
    let managed = purpose == "managed";
    if !matches!(purpose, "daemon" | "managed" | "command") {
        return Err("EINVAL: Invalid SSH operation");
    }
    let mut forward_count = 0usize;
    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg == "--" {
            break;
        }
        if arg == "-W" {
            let Some(target) = args.get(index + 1) else {
                return Err("EINVAL: SSH tunnel -W option requires a destination");
            };
            if !is_loopback_forward_target(target, managed) {
                return Err("EINVAL: SSH tunnel destination must be daemon loopback");
            }
            forward_count += 1;
            index += 2;
            continue;
        }
        if let Some(target) = arg.strip_prefix("-W") {
            if !is_loopback_forward_target(target, managed) {
                return Err("EINVAL: SSH tunnel destination must be daemon loopback");
            }
            forward_count += 1;
            index += 1;
            continue;
        }
        if ssh_option_takes_value(arg) {
            index += 2;
            continue;
        }
        index += 1;
    }

    if purpose != "command" {
        if forward_count == 0 {
            return Err("EINVAL: SSH tunnel requires a loopback -W destination");
        }
        if forward_count > 1 {
            return Err("EINVAL: SSH tunnel accepts only one -W destination");
        }
    }
    Ok(())
}

fn format_spawn_error(error: &io::Error) -> String {
    // Never include command arguments, paths, or environment values in errors.
    match error.kind() {
        io::ErrorKind::NotFound => "ENOENT: SSH executable not found".to_string(),
        io::ErrorKind::PermissionDenied => {
            "EACCES: Permission denied starting SSH executable".to_string()
        }
        io::ErrorKind::InvalidInput => "EINVAL: Invalid SSH process parameters".to_string(),
        kind => match error.raw_os_error() {
            Some(os_code) => format!("EIO: Failed to start SSH process ({kind:?}, os {os_code})"),
            None => format!("EIO: Failed to start SSH process ({kind:?})"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn validates_loopback_forward_and_args() {
        assert!(is_loopback_forward_target("127.0.0.1:4242", false));
        assert!(is_loopback_forward_target("[::1]:65535", false));
        assert!(is_loopback_forward_target("localhost:22", true));
        assert!(!is_loopback_forward_target("host:22", true));
        for bad in [
            "127.0.0.1:0",
            "127.0.0.1:65536",
            "0.0.0.0:22",
            "localhost:22",
        ] {
            assert!(!is_loopback_forward_target(bad, false));
        }

        let valid = vec_strings(&[
            "-T",
            "-W",
            "127.0.0.1:9001",
            "-i",
            "/home/user/.ssh/-Wkey",
            "--",
            "user@host",
        ]);
        assert!(validate_ssh_forward_args(&valid, "daemon").is_ok());

        let non_loopback = vec_strings(&["-T", "-W", "10.0.0.2:9001", "--", "user@host"]);
        assert!(validate_ssh_forward_args(&non_loopback, "daemon").is_err());
        assert!(validate_ssh_forward_args(&non_loopback, "command").is_err());

        let cmd_only = vec_strings(&["-T", "--", "user@host", "sh -s"]);
        assert!(validate_ssh_forward_args(&cmd_only, "command").is_ok());
        assert!(validate_ssh_forward_args(&cmd_only, "daemon").is_err());
    }

    #[test]
    fn tail_buffer_caps_bytes_and_sanitizes_errors() {
        let mut tail = TailBuffer::new(5);
        tail.push("你好世界".as_bytes());
        assert_eq!(tail.to_utf8_string(), "界");

        let err = io::Error::new(io::ErrorKind::NotFound, "/secret/path/ssh");
        let msg = format_spawn_error(&err);
        assert!(msg.starts_with("ENOENT:"));
        assert!(!msg.contains("secret"));

        let env_err =
            validate_env(&BTreeMap::from([("BAD=K".into(), "secret-val".into())])).unwrap_err();
        assert!(env_err.starts_with("EINVAL:"));
        assert!(!env_err.contains("secret-val"));
    }

    #[test]
    fn handle_and_status_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<NativeSshProcess>();
        assert_send::<SshExitStatus>();
    }
}
