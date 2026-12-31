//! Forward a managed direct-tcpip stream through the same bounded queues and
//! generation cancellation used for subprocess channels.
use super::*;
use crate::desktop::ssh::{binding::ManagedRoute, channel::SshProblem, probe::managed};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::Notify,
};

fn failure(code: &'static str) -> ChannelError {
    let problem = match code {
        "host_key_changed" => SshProblem::HostChanged,
        "new_fingerprint" => SshProblem::HostUnknown,
        "forwarding" => SshProblem::Forwarding,
        "unreachable" | "timeout" | "jump_failed" => SshProblem::Unreachable,
        _ => SshProblem::Auth,
    };
    ChannelError::BootstrapFailed {
        transport: TransportKind::Ssh,
        code: None,
        problem: Some(TransportProblem::Ssh(problem)),
        detail: problem.failure_code().to_owned(),
    }
}

impl DuplexProcess {
    pub(crate) fn managed(
        route: ManagedRoute,
        config: &ChannelConfig,
        cancel: Option<&CancelToken>,
    ) -> Result<Self, ChannelError> {
        let inner = DuplexInner::new(
            TransportKind::Ssh,
            config,
            DuplexStop::Managed {
                cancel: Notify::new(),
                input: Notify::new(),
                space: Notify::new(),
            },
            None,
        );
        let guard = inner.cancel_guard(cancel);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let io = inner.clone();
        let worker = thread::Builder::new()
            .name("kettu-ssh-managed".into())
            .spawn(move || {
                let DuplexStop::Managed {
                    cancel,
                    input,
                    space,
                } = &io.kill
                else {
                    return;
                };
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    let _ = tx.send(Err(failure("unreachable")));
                    return;
                };
                runtime.block_on(async {
                    let result = tokio::select! {
                        biased;
                        _ = cancel.notified() => Err(ChannelError::Cancelled),
                        result = managed::direct(&route) => result.map_err(failure),
                    };
                    let forward = match result {
                        Ok(stream) => stream,
                        Err(error) => {
                            let _ = tx.send(Err(error));
                            return;
                        }
                    };
                    if tx.send(Ok(())).is_err() {
                        return;
                    }
                    let (read, write) = tokio::io::split(forward.stream);
                    let result = tokio::select! {
                        biased;
                        _ = cancel.notified() => Err(io::ErrorKind::Interrupted.into()),
                        result = receive(&io,read,space) => result,
                        result = send(&io,write,input) => result,
                    };
                    let mut state = lock_unpoisoned(&io.state);
                    state.stdout_eof = true;
                    state.stderr_eof = true;
                    state.stdin_closed = true;
                    state.exited = true;
                    state.exited_at = Some(Instant::now());
                    state.exit_summary = Some(ExitSummary {
                        code: None,
                        problem: result
                            .err()
                            .map(|_| TransportProblem::Ssh(SshProblem::Unreachable)),
                        detail: String::new(),
                    });
                    io.wake_all();
                });
            })
            .map_err(|_| ChannelError::SpawnFailed {
                transport: TransportKind::Ssh,
                detail: "SSH worker unavailable".into(),
            })?;
        if let Err(error) = rx.recv().unwrap_or_else(|_| Err(failure("unreachable"))) {
            let _ = worker.join();
            return Err(error);
        }
        Ok(Self {
            pid: 0,
            inner,
            threads: Mutex::new(DuplexThreads {
                stdin: None,
                stdout: None,
                stderr: None,
                reaper: Some(worker),
            }),
            _cancel_guard: guard,
        })
    }
}

async fn receive(
    io: &DuplexInner,
    mut read: impl AsyncRead + Unpin,
    space: &Notify,
) -> io::Result<()> {
    let mut bytes = vec![0u8; STDOUT_CHUNK_BYTES];
    loop {
        let available = io
            .max_read_buffer_bytes
            .saturating_sub(lock_unpoisoned(&io.state).stdout_queued_bytes);
        if available == 0 {
            space.notified().await;
            continue;
        }
        let size = available.min(bytes.len());
        let n = read.read(&mut bytes[..size]).await?;
        if n == 0 {
            return Ok(());
        }
        let mut state = lock_unpoisoned(&io.state);
        if state.cancelled || state.shutdown {
            return Err(io::ErrorKind::Interrupted.into());
        }
        state.stdout_queue.push_back(bytes[..n].to_vec());
        state.stdout_queued_bytes += n;
        io.notify_recv.notify_all();
    }
}

async fn send(
    io: &DuplexInner,
    mut write: impl AsyncWrite + Unpin,
    input: &Notify,
) -> io::Result<()> {
    loop {
        let (next, eof) = {
            let mut state = lock_unpoisoned(&io.state);
            let next = state.stdin_queue.pop_front();
            if let Some(chunk) = &next {
                state.stdin_queued_bytes -= chunk.len();
                io.notify_stdin_space.notify_all();
            }
            (next, state.stdin_eof_requested)
        };
        if let Some(chunk) = next {
            write.write_all(&chunk).await?;
        } else if eof {
            write.shutdown().await?;
            // Half-close the sender and let the receive side drain trailing replies.
            return std::future::pending().await;
        } else {
            input.notified().await;
        }
    }
}
