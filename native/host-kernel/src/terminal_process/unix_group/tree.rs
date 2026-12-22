//! Unix termination for previously captured process trees. A snapshot identity
//! must match exactly before a signal, including after the grace period.

use crate::process_tree::NativeProcessRowInput;
use napi::bindgen_prelude::{Error, Result};
use napi_derive::napi;

#[cfg(any(unix, test))]
use super::{SignalKind, UnixGroupOps, errno_is_esrch};

#[napi(object, object_from_js = false)]
#[derive(Debug, PartialEq)]
pub struct NativeSignalFailure {
    pub target: i32,
    pub error: String,
}

#[napi(object, object_from_js = false)]
pub struct NativeStopCommandResult {
    pub failed: bool,
    pub failures: Vec<NativeSignalFailure>,
}

#[cfg(any(unix, test))]
pub(super) fn verified_members(
    ops: &impl UnixGroupOps,
    rows: Vec<NativeProcessRowInput>,
    failures: &mut Vec<NativeSignalFailure>,
) -> Vec<NativeProcessRowInput> {
    rows.into_iter()
        .filter(|row| {
            let pid = row.pid as i32;
            if pid <= 1 || f64::from(pid) != row.pid || pid as u32 == ops.self_pid() {
                return false;
            }
            let Some(actual) = ops.read_identity(pid as u32) else {
                if ops.probe_alive(pid) {
                    failures.push(NativeSignalFailure {
                        target: pid,
                        error: "Unable to verify process identity".into(),
                    });
                }
                return false;
            };
            !actual.dead
                && actual.started_at_ms > 0.0
                && actual.started_at_ms == row.started_at
                && f64::from(actual.pgid) == row.pgid
        })
        .collect()
}

#[cfg(any(unix, test))]
pub(super) fn send_verified(
    ops: &impl UnixGroupOps,
    targets: Vec<f64>,
    signal: SignalKind,
    failures: &mut Vec<NativeSignalFailure>,
) {
    let own_group = ops.self_pgid();
    for target in targets {
        let id = target as i32;
        // Never allow a wildcard, our own PID or our current process group.
        if f64::from(id) != target
            || (-1..=1).contains(&id)
            || id == i32::MIN
            || (id > 0 && id as u32 == ops.self_pid())
            || (id < 0 && own_group == Some(id.unsigned_abs()))
        {
            continue;
        }
        if let Err(code) = ops.send_signal(id, signal)
            && !errno_is_esrch(code)
        {
            failures.push(NativeSignalFailure {
                target: id,
                error: std::io::Error::from_raw_os_error(code).to_string(),
            });
        }
    }
}

#[napi]
pub async fn signal_unix_tree(
    members: Vec<NativeProcessRowInput>,
    leaders: Vec<f64>,
    force: bool,
) -> Result<Vec<NativeSignalFailure>> {
    #[cfg(unix)]
    {
        tokio::task::spawn_blocking(move || {
            let ops = super::RealUnixGroupOps;
            let mut failures = Vec::new();
            let verified = verified_members(&ops, members, &mut failures);
            let own_group = ops.self_pgid();
            let leaders = leaders
                .into_iter()
                .filter(|id| Some(*id as u32) != own_group)
                .collect();
            let targets = crate::process_tree::select_signal_targets(verified, leaders);
            let signal = if force {
                SignalKind::Kill
            } else {
                SignalKind::Term
            };
            send_verified(&ops, targets, signal, &mut failures);
            failures
        })
        .await
        .map_err(|_| Error::from_reason("Unix tree cleanup worker failed"))
    }
    #[cfg(not(unix))]
    {
        let _ = (members, leaders, force);
        Err(Error::from_reason(
            "Unix process trees are unavailable on this platform",
        ))
    }
}

#[cfg(unix)]
async fn command_pass(
    members: &mut Vec<NativeProcessRowInput>,
    signal: Option<SignalKind>,
    failures: &mut Vec<NativeSignalFailure>,
) -> Result<bool> {
    let pending = std::mem::take(members);
    let (remaining, errors, unverified) = tokio::task::spawn_blocking(move || -> Result<_> {
        let ops = super::RealUnixGroupOps;
        let mut errors = Vec::new();
        // Refresh outsiders before both signals. A user or agent may have
        // joined the group while we waited, in which case signal by PID.
        let all = if signal.is_some() {
            super::super::list_process_tree_rows_sync(false)?
                .into_iter()
                .map(|row| NativeProcessRowInput {
                    pid: f64::from(row.pid),
                    ppid: f64::from(row.ppid),
                    pgid: f64::from(row.pgid),
                    started_at: row.started_at,
                    command: None,
                })
                .collect()
        } else {
            Vec::new()
        };
        let verified = verified_members(&ops, pending, &mut errors);
        let unverified = !errors.is_empty();
        if let Some(signal) = signal {
            let targets =
                crate::process_tree::select_safe_subtree_signal_targets(verified.clone(), all);
            send_verified(&ops, targets, signal, &mut errors);
        }
        Ok((verified, errors, unverified))
    })
    .await
    .map_err(|_| Error::from_reason("Unix command cleanup worker failed"))??;
    *members = remaining;
    failures.extend(errors);
    Ok(unverified)
}

#[napi]
pub async fn stop_unix_command(
    subtree: Vec<NativeProcessRowInput>,
    grace_ms: u32,
) -> Result<NativeStopCommandResult> {
    #[cfg(unix)]
    {
        use std::time::Duration;
        use tokio::time::{Instant, sleep_until};
        let mut members = subtree;
        let mut failures = Vec::new();
        let mut unverified =
            command_pass(&mut members, Some(SignalKind::Term), &mut failures).await?;
        let deadline = Instant::now() + Duration::from_millis(u64::from(grace_ms));
        while !members.is_empty() && Instant::now() < deadline {
            unverified |= command_pass(&mut members, None, &mut failures).await?;
            if !members.is_empty() {
                sleep_until(deadline.min(Instant::now() + Duration::from_millis(100))).await;
            }
        }
        if !members.is_empty() {
            unverified |= command_pass(&mut members, Some(SignalKind::Kill), &mut failures).await?;
        }
        if !failures.is_empty() {
            unverified |= command_pass(&mut members, None, &mut failures).await?;
        }
        Ok(NativeStopCommandResult {
            failed: unverified || (!failures.is_empty() && !members.is_empty()),
            failures,
        })
    }
    #[cfg(not(unix))]
    {
        let _ = (subtree, grace_ms);
        Err(Error::from_reason(
            "Unix commands are unavailable on this platform",
        ))
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    use std::time::Duration;

    #[tokio::test]
    async fn stale_snapshot_does_not_signal_new_occupant_but_current_command_stops() {
        let mut child = Command::new("sleep")
            .arg("20")
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        let identity = super::super::super::read_unix_process_identity_sync(pid).unwrap();
        let row = NativeProcessRowInput {
            pid: pid.into(),
            ppid: std::process::id().into(),
            pgid: identity.pgid.into(),
            started_at: identity.started_at_ms,
            command: None,
        };
        let stale = NativeProcessRowInput {
            started_at: row.started_at - 1.0,
            ..row.clone()
        };
        let failures = signal_unix_tree(vec![stale], vec![row.pid], true)
            .await
            .unwrap();
        assert!(failures.is_empty());
        assert!(child.try_wait().unwrap().is_none());
        let stopped = stop_unix_command(vec![row], 200).await.unwrap();
        assert!(!stopped.failed);
        assert!(stopped.failures.is_empty());
        for _ in 0..100 {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(!status.success());
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        child.kill().unwrap();
        child.wait().unwrap();
        panic!("verified Unix command did not exit");
    }
}
