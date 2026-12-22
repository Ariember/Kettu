//! Managed `wsl.exe` bridge forwarding process on Tokio.
//!
//! Direct counterpart to `ssh.rs`: spawns `wsl.exe -d <distro> --cd ~ --exec sh -c "... bridge <port>"`
//! with pull-based stdout backpressure, Promise-based stdin backpressure,
//! UTF-16LE/UTF-8 decoded stderr tail retention, hidden Windows console creation,
//! and process-tree cleanup without ever invoking `wsl --shutdown` or `--terminate`.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use napi::bindgen_prelude::{Buffer, Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{Mutex as AsyncMutex, watch};

use super::common::{
    WslChildTreeGuard, WslTailBuffer, build_wsl_command, classify_wsl_problem_inner,
    format_wsl_spawn_error, wait_true, wsl_kettu_command,
};

const STDOUT_CHUNK_BYTES: usize = 16 * 1024;
const STDERR_CHUNK_BYTES: usize = 8 * 1024;
const MIN_STDERR_BYTES: usize = 4 * 1024;
const DEFAULT_STDERR_BYTES: usize = 32 * 1024;
const MAX_STDERR_BYTES: usize = 1024 * 1024;
const DEFAULT_EXIT_DRAIN_MS: u32 = 1_000;
const MAX_EXIT_DRAIN_MS: u32 = 30_000;

#[napi(object)]
pub struct WslForwardRequest {
    pub command: String,
    pub program_args: Vec<String>,
    pub distro: String,
    pub port: u32,
    pub env: Option<BTreeMap<String, String>>,
    pub max_stderr_bytes: Option<u32>,
    pub exit_drain_ms: Option<u32>,
}

#[derive(Clone)]
#[napi(object, object_from_js = false, use_nullable = true)]
pub struct WslForwardExitStatus {
    pub code: Option<i32>,
    pub stderr: String,
    pub problem: Option<String>,
}

fn validate_loopback_port(port: u32) -> std::result::Result<u16, &'static str> {
    if (1..=65_535).contains(&port) {
        Ok(port as u16)
    } else {
        Err("EINVAL: WSL bridge port must be between 1 and 65535")
    }
}

#[napi]
pub async fn spawn_wsl_forward(request: WslForwardRequest) -> Result<NativeWslForward> {
    let port = validate_loopback_port(request.port).map_err(Error::from_reason)?;
    let bridge_cmd = wsl_kettu_command(&format!("bridge {port}"));
    let exec_command = vec!["sh".to_string(), "-c".to_string(), bridge_cmd];
    let mut cmd = build_wsl_command(
        &request.command,
        &request.program_args,
        &request.distro,
        &exec_command,
        request.env.as_ref(),
        true,
    )
    .map_err(Error::from_reason)?;

    let max_stderr = request
        .max_stderr_bytes
        .map_or(DEFAULT_STDERR_BYTES, |limit| limit as usize)
        .clamp(MIN_STDERR_BYTES, MAX_STDERR_BYTES);
    let exit_drain = Duration::from_millis(u64::from(
        request
            .exit_drain_ms
            .unwrap_or(DEFAULT_EXIT_DRAIN_MS)
            .min(MAX_EXIT_DRAIN_MS),
    ));

    let mut child = cmd
        .spawn()
        .map_err(|err| Error::from_reason(format_wsl_spawn_error(&err)))?;

    let pid = child.id().unwrap_or(0);
    #[cfg(unix)]
    let guard_pid = (pid > 0).then_some(pid);
    #[cfg(windows)]
    let job = match crate::pty::windows_job::WindowsJobGroup::for_child(&mut child) {
        Ok(job) => job,
        Err(err) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(super::common::KILL_REAP_GRACE, child.wait()).await;
            return Err(Error::from_reason(format_wsl_spawn_error(&err)));
        }
    };

    let (Some(stdin), Some(stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let mut guard = WslChildTreeGuard::new(
            child,
            #[cfg(unix)]
            guard_pid,
            #[cfg(windows)]
            job,
        );
        let _ = guard.terminate_and_reap().await;
        return Err(Error::from_reason(
            "EIO: Failed to attach WSL bridge standard pipes",
        ));
    };

    let mut guard = WslChildTreeGuard::new(
        child,
        #[cfg(unix)]
        guard_pid,
        #[cfg(windows)]
        job,
    );

    let (cancel_tx, mut kill_rx) = watch::channel(false);
    let (exited_tx, exited_rx) = watch::channel(false);
    let (done_tx, done_rx) = watch::channel(None);
    let stderr_tail = Arc::new(StdMutex::new(WslTailBuffer::new(max_stderr)));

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
                Err(_) => return Err("WSL bridge diagnostics read failed"),
            }
        }
    });

    let stderr_final = Arc::clone(&stderr_tail);
    tokio::spawn(async move {
        let mut code = tokio::select! {
            res = guard.wait() => res.map(|s| s.code()).map_err(|_| "WSL bridge wait failed"),
            _ = wait_true(&mut kill_rx) => {
                let _ = guard.terminate_and_reap().await;
                Ok(None)
            }
        };
        exited_tx.send_replace(true);
        if *kill_rx.borrow() {
            stderr_task.abort();
        } else {
            match tokio::time::timeout(exit_drain, &mut stderr_task).await {
                Err(_) => stderr_task.abort(),
                Ok(Ok(Ok(()))) => {}
                Ok(_) => code = Err("WSL bridge diagnostics read failed"),
            }
        }
        let result = code.map(|code| {
            let stderr_text = stderr_final
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .to_decoded_string();
            let problem = if code == Some(0) {
                None
            } else {
                classify_wsl_problem_inner(&stderr_text).map(str::to_string)
            };
            WslForwardExitStatus {
                code,
                stderr: stderr_text,
                problem,
            }
        });
        done_tx.send_replace(Some(result));
    });

    Ok(NativeWslForward {
        pid,
        inner: Arc::new(ForwardInner {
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

struct ForwardInner {
    stdin: AsyncMutex<Option<ChildStdin>>,
    stdout: AsyncMutex<Option<ChildStdout>>,
    stderr_tail: Arc<StdMutex<WslTailBuffer>>,
    cancel_tx: watch::Sender<bool>,
    exited_rx: watch::Receiver<bool>,
    done_rx: watch::Receiver<Option<std::result::Result<WslForwardExitStatus, &'static str>>>,
    exit_drain: Duration,
}

impl ForwardInner {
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
            result = stdout.read(&mut buf) => {
                result.map_err(|_| Error::from_reason("WSL bridge output read failed"))?
            }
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
            return Err(Error::from_reason("EPIPE: WSL bridge stdin pipe closed"));
        };
        if *self.cancel_tx.borrow() || *self.exited_rx.borrow() {
            *guard = None;
            return Err(Error::from_reason("EPIPE: WSL bridge stdin pipe closed"));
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
                Err(Error::from_reason("EPIPE: WSL bridge stdin pipe closed"))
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
            .to_decoded_string()
    }

    async fn wait(&self) -> Result<WslForwardExitStatus> {
        let mut rx = self.done_rx.clone();
        rx.wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|guard| guard.clone())
            .unwrap_or(Err("WSL bridge supervisor stopped"))
            .map_err(Error::from_reason)
    }

    fn kill(&self) {
        self.cancel_tx.send_replace(true);
    }
}

#[napi]
pub struct NativeWslForward {
    pid: u32,
    inner: Arc<ForwardInner>,
}

#[napi]
impl NativeWslForward {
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
    pub fn wait<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, WslForwardExitStatus>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.wait().await })
    }

    #[napi]
    pub fn kill(&self) {
        self.inner.kill();
    }
}

impl Drop for NativeWslForward {
    fn drop(&mut self) {
        self.inner.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_port_and_send_bounds() {
        assert_eq!(validate_loopback_port(1), Ok(1));
        assert_eq!(validate_loopback_port(65_535), Ok(65_535));
        assert!(validate_loopback_port(0).is_err());
        assert!(validate_loopback_port(65_536).is_err());

        fn assert_send<T: Send>() {}
        assert_send::<NativeWslForward>();
        assert_send::<WslForwardExitStatus>();
    }
}
