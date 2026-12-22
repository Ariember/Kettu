//! One-shot WSL subprocess execution and streaming stdin file transfer on Tokio.
//!
//! Replaces Node `child_process.spawn` and `fs.createReadStream` for `runWsl`
//! and `pipeFileToWsl` with bounded tail output buffers, WSL UTF-16LE/UTF-8
//! decoding, problem classification, cancellation, deadlines, and process-tree
//! reaping.

use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use napi::bindgen_prelude::{Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::common::{
    DEFAULT_MAX_OUTPUT_BYTES, MAX_OUTPUT_BYTES_LIMIT, WslChildTreeGuard, WslTailBuffer,
    build_wsl_command, classify_wsl_problem_inner, format_wsl_file_error, format_wsl_spawn_error,
};
use crate::process_status::os_error_code;

const PIPE_READ_CHUNK_BYTES: usize = 16 * 1024;
const FILE_READ_CHUNK_BYTES: usize = 64 * 1024;
const SCRIPT_TIMEOUT_MESSAGE: &str = "Timed out waiting for WSL command";
const TRANSFER_TIMEOUT_MESSAGE: &str = "Timed out transferring package into WSL";

#[napi(object)]
pub struct WslRunScriptRequest {
    pub command: String,
    pub program_args: Vec<String>,
    pub distro: String,
    pub script: String,
    pub env: Option<BTreeMap<String, String>>,
    pub timeout_ms: u32,
    pub max_output_bytes: Option<u32>,
}

#[napi(object)]
pub struct WslPipeFileRequest {
    pub command: String,
    pub program_args: Vec<String>,
    pub distro: String,
    pub shell_command: String,
    pub file_path: String,
    pub env: Option<BTreeMap<String, String>>,
    pub timeout_ms: u32,
    pub max_output_bytes: Option<u32>,
}

#[derive(Clone)]
#[napi(object, object_from_js = false, use_nullable = true)]
pub struct WslRunResult {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub problem: Option<String>,
    pub cancelled: bool,
    pub timed_out: bool,
    pub spawned: bool,
}

impl WslRunResult {
    fn cancelled() -> Self {
        Self {
            code: None,
            stdout: String::new(),
            stderr: String::new(),
            problem: None,
            cancelled: true,
            timed_out: false,
            spawned: false,
        }
    }

    fn spawn_failed(message: String, missing: bool) -> Self {
        Self {
            code: None,
            stdout: String::new(),
            stderr: message,
            problem: if missing {
                Some("missing".to_string())
            } else {
                None
            },
            cancelled: false,
            timed_out: false,
            spawned: false,
        }
    }
}

#[napi]
pub struct NativeWslRunCancel {
    sender: Option<oneshot::Sender<()>>,
    receiver: Option<oneshot::Receiver<()>>,
}

#[napi]
impl NativeWslRunCancel {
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
    pub fn run_script<'env>(
        &mut self,
        env: &'env Env,
        request: WslRunScriptRequest,
    ) -> Result<PromiseRaw<'env, WslRunResult>> {
        let receiver = self
            .receiver
            .take()
            .ok_or_else(|| Error::from_reason("WSL command already used or disposed"))?;
        let exec_command = vec!["sh".to_string(), "-s".to_string()];
        let max_output = request
            .max_output_bytes
            .map_or(DEFAULT_MAX_OUTPUT_BYTES, |limit| limit as usize)
            .min(MAX_OUTPUT_BYTES_LIMIT);
        env.spawn_future(execute_wsl_run(
            RunSpec {
                command: request.command,
                program_args: request.program_args,
                distro: request.distro,
                exec_command,
                env: request.env,
                timeout_ms: request.timeout_ms,
                max_output_bytes: max_output,
                timeout_message: SCRIPT_TIMEOUT_MESSAGE,
                stdin_source: StdinSource::Script(request.script.into_bytes()),
            },
            receiver,
        ))
    }

    #[napi]
    pub fn pipe_file<'env>(
        &mut self,
        env: &'env Env,
        request: WslPipeFileRequest,
    ) -> Result<PromiseRaw<'env, WslRunResult>> {
        let receiver = self
            .receiver
            .take()
            .ok_or_else(|| Error::from_reason("WSL command already used or disposed"))?;
        if request.file_path.is_empty() || request.file_path.contains('\0') {
            return Err(Error::from_reason("EINVAL: Invalid WSL transfer file path"));
        }
        let exec_command = vec!["sh".to_string(), "-c".to_string(), request.shell_command];
        let max_output = request
            .max_output_bytes
            .map_or(DEFAULT_MAX_OUTPUT_BYTES, |limit| limit as usize)
            .min(MAX_OUTPUT_BYTES_LIMIT);
        env.spawn_future(execute_wsl_run(
            RunSpec {
                command: request.command,
                program_args: request.program_args,
                distro: request.distro,
                exec_command,
                env: request.env,
                timeout_ms: request.timeout_ms,
                max_output_bytes: max_output,
                timeout_message: TRANSFER_TIMEOUT_MESSAGE,
                stdin_source: StdinSource::File(request.file_path),
            },
            receiver,
        ))
    }
}

impl Drop for NativeWslRunCancel {
    fn drop(&mut self) {
        self.dispose();
    }
}

#[napi]
pub fn create_wsl_run_cancel() -> NativeWslRunCancel {
    let (sender, receiver) = oneshot::channel();
    NativeWslRunCancel {
        sender: Some(sender),
        receiver: Some(receiver),
    }
}

enum StdinSource {
    Script(Vec<u8>),
    File(String),
}

struct RunSpec {
    command: String,
    program_args: Vec<String>,
    distro: String,
    exec_command: Vec<String>,
    env: Option<BTreeMap<String, String>>,
    timeout_ms: u32,
    max_output_bytes: usize,
    timeout_message: &'static str,
    stdin_source: StdinSource,
}

enum FeedError {
    File(io::Error),
    Pipe(io::Error),
}

async fn feed_stdin(
    mut stdin: tokio::process::ChildStdin,
    source: StdinSource,
) -> std::result::Result<(), FeedError> {
    match source {
        StdinSource::Script(bytes) => stdin.write_all(&bytes).await.map_err(FeedError::Pipe)?,
        StdinSource::File(path) => {
            let mut file = tokio::fs::File::open(path).await.map_err(FeedError::File)?;
            let mut buf = vec![0; FILE_READ_CHUNK_BYTES];
            loop {
                match file.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => stdin.write_all(&buf[..n]).await.map_err(FeedError::Pipe)?,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => return Err(FeedError::File(err)),
                }
            }
        }
    }
    stdin.shutdown().await.map_err(FeedError::Pipe)
}

async fn execute_wsl_run(spec: RunSpec, mut cancel: oneshot::Receiver<()>) -> Result<WslRunResult> {
    if !matches!(cancel.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
        return Ok(WslRunResult::cancelled());
    }

    let mut cmd = build_wsl_command(
        &spec.command,
        &spec.program_args,
        &spec.distro,
        &spec.exec_command,
        spec.env.as_ref(),
        true,
    )
    .map_err(Error::from_reason)?;

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            let missing = os_error_code(&err) == "ENOENT";
            return Ok(WslRunResult::spawn_failed(
                format_wsl_spawn_error(&err),
                missing,
            ));
        }
    };

    #[cfg(unix)]
    let pid = child.id().filter(|&id| id > 0);
    #[cfg(windows)]
    let job = match crate::pty::windows_job::WindowsJobGroup::for_child(&mut child) {
        Ok(job) => job,
        Err(err) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(super::common::KILL_REAP_GRACE, child.wait()).await;
            return Ok(WslRunResult::spawn_failed(
                format_wsl_spawn_error(&err),
                false,
            ));
        }
    };

    let (Some(stdin), Some(mut stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let mut guard = WslChildTreeGuard::new(
            child,
            #[cfg(unix)]
            pid,
            #[cfg(windows)]
            job,
        );
        let _ = guard.terminate_and_reap().await;
        return Err(Error::from_reason(
            "EIO: Failed to attach WSL standard pipes",
        ));
    };

    let mut guard = WslChildTreeGuard::new(
        child,
        #[cfg(unix)]
        pid,
        #[cfg(windows)]
        job,
    );

    let mut input = Box::pin(feed_stdin(stdin, spec.stdin_source));
    let mut stdin_active = true;

    let mut stdout_tail = WslTailBuffer::new(spec.max_output_bytes);
    let mut stderr_tail = WslTailBuffer::new(spec.max_output_bytes);
    let mut out_buf = vec![0u8; PIPE_READ_CHUNK_BYTES];
    let mut err_buf = vec![0u8; PIPE_READ_CHUNK_BYTES];
    let mut reading_stdout = true;
    let mut reading_stderr = true;
    let mut status = None;
    let mut cancelled = false;
    let mut timed_out = false;
    let mut file_error: Option<io::Error> = None;
    let mut pipe_error = None;
    let deadline = Instant::now() + Duration::from_millis(u64::from(spec.timeout_ms));

    // Do not reap the group leader while a descendant still holds a pipe.
    // Cancellation and the original deadline cover all three streams.
    while status.is_none() {
        tokio::select! {
            biased;
            _ = &mut cancel => {
                cancelled = true;
                break;
            }
            _ = tokio::time::sleep_until(deadline) => {
                timed_out = true;
                break;
            }
            res = &mut input, if stdin_active => {
                stdin_active = false;
                match res {
                    Ok(()) => {}
                    Err(FeedError::File(err)) => {
                        file_error = Some(err);
                        break;
                    }
                    Err(FeedError::Pipe(err)) => pipe_error = Some(err),
                }
            }
            exit = guard.wait(), if !stdin_active && !reading_stdout && !reading_stderr => {
                status = Some(exit.map_err(|_| Error::from_reason("WSL process wait failed"))?);
            }
            res = stdout.read(&mut out_buf), if reading_stdout => {
                match res {
                    Ok(0) => reading_stdout = false,
                    Ok(n) => stdout_tail.push(&out_buf[..n]),
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return Err(Error::from_reason("WSL stdout read failed")),
                }
            }
            res = stderr.read(&mut err_buf), if reading_stderr => {
                match res {
                    Ok(0) => reading_stderr = false,
                    Ok(n) => stderr_tail.push(&err_buf[..n]),
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return Err(Error::from_reason("WSL stderr read failed")),
                }
            }
        }
    }

    drop(input);
    drop(stdout);
    drop(stderr);

    if cancelled || timed_out || file_error.is_some() {
        let _ = guard.terminate_and_reap().await;
    }

    if cancelled {
        return Ok(WslRunResult {
            code: None,
            stdout: String::new(),
            stderr: String::new(),
            problem: None,
            cancelled: true,
            timed_out: false,
            spawned: true,
        });
    }

    if let Some(err) = file_error {
        return Ok(WslRunResult {
            code: Some(1),
            stdout: String::new(),
            stderr: format_wsl_file_error(&err),
            problem: None,
            cancelled: false,
            timed_out: false,
            spawned: true,
        });
    }

    let stdout_text = stdout_tail.to_decoded_string();
    let stderr_text = stderr_tail.to_decoded_string();

    if timed_out {
        let combined = format!("{stdout_text}\n{stderr_text}");
        let problem = classify_wsl_problem_inner(&combined).map(str::to_string);
        return Ok(WslRunResult {
            code: None,
            stdout: stdout_text,
            stderr: if stderr_text.is_empty() {
                spec.timeout_message.to_string()
            } else {
                stderr_text
            },
            problem,
            cancelled: false,
            timed_out: true,
            spawned: true,
        });
    }

    let code = status.and_then(|s| s.code());
    // Preserve diagnostics from a failed WSL command (e.g. missing distro).
    // A zero exit cannot make an incomplete transfer successful.
    if code == Some(0)
        && let Some(err) = pipe_error
    {
        return Ok(WslRunResult {
            code: Some(1),
            stdout: stdout_text,
            stderr: format!(
                "{}: WSL closed its input before the transfer completed",
                os_error_code(&err)
            ),
            problem: None,
            cancelled: false,
            timed_out: false,
            spawned: true,
        });
    }
    let problem = if code == Some(0) {
        None
    } else {
        let combined = format!("{stdout_text}\n{stderr_text}");
        classify_wsl_problem_inner(&combined).map(str::to_string)
    };

    Ok(WslRunResult {
        code,
        stdout: stdout_text,
        stderr: stderr_text,
        problem,
        cancelled: false,
        timed_out: false,
        spawned: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<NativeWslRunCancel>();
        assert_send::<WslRunResult>();
        assert_send::<WslRunScriptRequest>();
        assert_send::<WslPipeFileRequest>();
    }
}
