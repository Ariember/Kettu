//! Safe Unix process-group cleanup with PID-reuse verification, self/group
//! protection, optional single-PID fallback, and Tokio-based cancellation.
//!
//! All OS probes and `kill(2)` syscalls run on Tokio's blocking thread pool so
//! the Node.js event loop is never blocked.

mod tree;

pub use tree::{NativeSignalFailure, NativeStopCommandResult, signal_unix_tree, stop_unix_command};

use napi::bindgen_prelude::{Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use tokio::sync::oneshot;

#[cfg(any(unix, test))]
use std::time::Duration;

#[cfg(any(unix, test))]
use super::UnixProcessIdentity;
use super::parse_pid_f64;

#[cfg(any(unix, test))]
const UNIX_START_SLACK_MS: f64 = 2_000.0;

#[cfg(any(unix, test))]
const GRACE_POLL_STEP_MS: u64 = 50;

#[napi(object)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeUnixKillGroupRequest {
    pub pid: f64,
    /// Grace period in milliseconds between `SIGTERM` and `SIGKILL` when
    /// neither `force_only` nor `term_only` is set.
    pub grace_ms: u32,
    /// When true, sends `SIGKILL` immediately without `SIGTERM` or grace wait.
    pub force_only: Option<bool>,
    /// When true, sends `SIGTERM` only and does not escalate to `SIGKILL`.
    pub term_only: Option<bool>,
    /// Optional expected process start time (Unix epoch ms) used to refuse
    /// signaling if the leader PID has already been reused.
    pub expected_started_at_ms: Option<f64>,
    /// When true, falls back to signaling `pid` directly if signaling `-pid`
    /// fails with `ESRCH` while `pid` is still alive.
    pub fallback_to_pid: Option<bool>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NativeUnixKillGroupResult {
    pub signalled_term: bool,
    pub signalled_kill: bool,
    pub exited: bool,
    pub cancelled: bool,
    pub pid_reused: bool,
    pub permission_denied: bool,
    pub used_pid_fallback: bool,
}

#[cfg_attr(not(any(unix, test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq)]
struct ValidatedUnixKillGroupRequest {
    pid: u32,
    grace_ms: u32,
    force_only: bool,
    term_only: bool,
    expected_started_at_ms: Option<f64>,
    fallback_to_pid: bool,
}

fn validate_request(raw: &NativeUnixKillGroupRequest) -> Result<ValidatedUnixKillGroupRequest> {
    let pid = parse_pid_f64(raw.pid)?;
    if pid > i32::MAX as u32 {
        return Err(Error::from_reason("Invalid Unix process ID"));
    }
    let expected_started_at_ms = match raw.expected_started_at_ms {
        Some(ms) => {
            if !ms.is_finite() || ms < 0.0 {
                return Err(Error::from_reason("Invalid process start timestamp"));
            }
            (ms > 0.0).then_some(ms)
        }
        None => None,
    };
    Ok(ValidatedUnixKillGroupRequest {
        pid,
        grace_ms: raw.grace_ms,
        force_only: raw.force_only.unwrap_or(false),
        term_only: raw.term_only.unwrap_or(false),
        expected_started_at_ms,
        fallback_to_pid: raw.fallback_to_pid.unwrap_or(false),
    })
}

#[napi]
pub struct UnixProcessGroupKillCancel {
    sender: Option<oneshot::Sender<()>>,
    receiver: Option<oneshot::Receiver<()>>,
}

#[napi]
impl UnixProcessGroupKillCancel {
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
        request: NativeUnixKillGroupRequest,
    ) -> Result<PromiseRaw<'env, NativeUnixKillGroupResult>> {
        let validated = validate_request(&request)?;
        let receiver = self.receiver.take().ok_or_else(|| {
            Error::from_reason("Unix process group kill already used or disposed")
        })?;
        env.spawn_future(execute_unix_group_kill_platform(validated, receiver))
    }
}

/// Creates a cancellable handle for safe Unix process-group termination.
#[napi]
pub fn create_unix_process_group_kill() -> UnixProcessGroupKillCancel {
    let (sender, receiver) = oneshot::channel();
    UnixProcessGroupKillCancel {
        sender: Some(sender),
        receiver: Some(receiver),
    }
}

#[cfg(any(unix, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SignalKind {
    Term,
    Kill,
}

#[cfg(any(unix, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SendOutcome {
    SignalledGroup,
    SignalledPidFallback,
    AlreadyGone,
    PermissionDenied,
}

#[cfg(any(unix, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeOutcome {
    Alive,
    Gone,
    PidReused,
}

#[cfg(any(unix, test))]
trait UnixGroupOps: Send + Sync + 'static {
    fn self_pid(&self) -> u32;
    fn self_pgid(&self) -> Option<u32>;
    fn read_identity(&self, pid: u32) -> Option<UnixProcessIdentity>;
    fn send_signal(&self, target: i32, signal: SignalKind) -> std::result::Result<(), i32>;
    fn probe_alive(&self, target: i32) -> bool;
}

#[cfg(any(unix, test))]
fn is_pid_reused(
    identity: Option<UnixProcessIdentity>,
    expected_started_at_ms: Option<f64>,
) -> bool {
    let Some(expected) = expected_started_at_ms else {
        return false;
    };
    let Some(actual) = identity else {
        return false;
    };
    if !actual.started_at_ms.is_finite() || actual.started_at_ms <= 0.0 {
        return false;
    }
    (actual.started_at_ms - expected).abs() > UNIX_START_SLACK_MS
}

#[cfg(any(unix, test))]
fn is_protected_unix_target(pid: u32, self_pid: u32, self_pgid: Option<u32>) -> bool {
    // Guard pid <= 1 so kill(-1, sig) can never broadcast to every process.
    if pid <= 1 || pid == self_pid {
        return true;
    }
    self_pgid.is_some_and(|pgid| pgid > 0 && pid == pgid)
}

#[cfg(any(unix, test))]
fn errno_is_esrch(errno: i32) -> bool {
    #[cfg(unix)]
    {
        errno == libc::ESRCH
    }
    #[cfg(not(unix))]
    {
        errno == 3
    }
}

#[cfg(any(unix, test))]
fn send_group_or_fallback<O: UnixGroupOps>(
    ops: &O,
    pid: u32,
    signal: SignalKind,
    fallback_to_pid: bool,
) -> SendOutcome {
    let pgid_target = -(pid as i32);
    match ops.send_signal(pgid_target, signal) {
        Ok(()) => SendOutcome::SignalledGroup,
        Err(errno) if errno_is_esrch(errno) => {
            if !fallback_to_pid {
                return SendOutcome::AlreadyGone;
            }
            match ops.send_signal(pid as i32, signal) {
                Ok(()) => SendOutcome::SignalledPidFallback,
                Err(pid_errno) if errno_is_esrch(pid_errno) => SendOutcome::AlreadyGone,
                Err(_) => SendOutcome::PermissionDenied,
            }
        }
        Err(_) => SendOutcome::PermissionDenied,
    }
}

#[cfg(any(unix, test))]
fn probe_group_status<O: UnixGroupOps>(
    ops: &O,
    pid: u32,
    expected_started_at_ms: Option<f64>,
    check_pid_fallback: bool,
) -> ProbeOutcome {
    if is_pid_reused(ops.read_identity(pid), expected_started_at_ms) {
        return ProbeOutcome::PidReused;
    }
    if ops.probe_alive(-(pid as i32)) {
        return ProbeOutcome::Alive;
    }
    if check_pid_fallback && ops.probe_alive(pid as i32) {
        return ProbeOutcome::Alive;
    }
    ProbeOutcome::Gone
}

#[cfg(any(unix, test))]
async fn execute_unix_group_kill<O: UnixGroupOps>(
    ops: std::sync::Arc<O>,
    req: ValidatedUnixKillGroupRequest,
    mut cancel_rx: oneshot::Receiver<()>,
) -> Result<NativeUnixKillGroupResult> {
    let mut result = NativeUnixKillGroupResult::default();

    if is_protected_unix_target(req.pid, ops.self_pid(), ops.self_pgid()) {
        return Ok(result);
    }

    if cancel_rx.try_recv().is_ok() {
        result.cancelled = true;
        return Ok(result);
    }

    if req.force_only {
        let ops_kill = std::sync::Arc::clone(&ops);
        let outcome = tokio::task::spawn_blocking(move || {
            if is_pid_reused(ops_kill.read_identity(req.pid), req.expected_started_at_ms) {
                return None;
            }
            Some(send_group_or_fallback(
                ops_kill.as_ref(),
                req.pid,
                SignalKind::Kill,
                req.fallback_to_pid,
            ))
        })
        .await
        .map_err(|_| Error::from_reason("Unix process cleanup worker failed"))?;

        match outcome {
            None => result.pid_reused = true,
            Some(SendOutcome::SignalledGroup) => result.signalled_kill = true,
            Some(SendOutcome::SignalledPidFallback) => {
                result.signalled_kill = true;
                result.used_pid_fallback = true;
            }
            Some(SendOutcome::AlreadyGone) => result.exited = true,
            Some(SendOutcome::PermissionDenied) => result.permission_denied = true,
        }
        return Ok(result);
    }

    let ops_term = std::sync::Arc::clone(&ops);
    let term_outcome = tokio::task::spawn_blocking(move || {
        if is_pid_reused(ops_term.read_identity(req.pid), req.expected_started_at_ms) {
            return None;
        }
        Some(send_group_or_fallback(
            ops_term.as_ref(),
            req.pid,
            SignalKind::Term,
            req.fallback_to_pid,
        ))
    })
    .await
    .map_err(|_| Error::from_reason("Unix process cleanup worker failed"))?;

    match term_outcome {
        None => {
            result.pid_reused = true;
            return Ok(result);
        }
        Some(SendOutcome::SignalledGroup) => {
            result.signalled_term = true;
        }
        Some(SendOutcome::SignalledPidFallback) => {
            result.signalled_term = true;
            result.used_pid_fallback = true;
        }
        Some(SendOutcome::AlreadyGone) => {
            result.exited = true;
            return Ok(result);
        }
        Some(SendOutcome::PermissionDenied) => {
            result.permission_denied = true;
            return Ok(result);
        }
    }

    if req.term_only {
        return Ok(result);
    }

    if req.grace_ms > 0 {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(u64::from(req.grace_ms));
        loop {
            if cancel_rx.try_recv().is_ok() {
                result.cancelled = true;
                return Ok(result);
            }

            let ops_probe = std::sync::Arc::clone(&ops);
            let check_pid = result.used_pid_fallback;
            let status = tokio::task::spawn_blocking(move || {
                probe_group_status(
                    ops_probe.as_ref(),
                    req.pid,
                    req.expected_started_at_ms,
                    check_pid,
                )
            })
            .await
            .map_err(|_| Error::from_reason("Unix process cleanup worker failed"))?;

            match status {
                ProbeOutcome::Gone => {
                    result.exited = true;
                    return Ok(result);
                }
                ProbeOutcome::PidReused => {
                    result.pid_reused = true;
                    return Ok(result);
                }
                ProbeOutcome::Alive => {}
            }

            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let step = remaining.min(Duration::from_millis(GRACE_POLL_STEP_MS));
            tokio::select! {
                _ = &mut cancel_rx => {
                    result.cancelled = true;
                    return Ok(result);
                }
                _ = tokio::time::sleep(step) => {}
            }
        }
    }

    if cancel_rx.try_recv().is_ok() {
        result.cancelled = true;
        return Ok(result);
    }

    let ops_kill = std::sync::Arc::clone(&ops);
    let check_pid = result.used_pid_fallback;
    let kill_outcome = tokio::task::spawn_blocking(move || {
        match probe_group_status(
            ops_kill.as_ref(),
            req.pid,
            req.expected_started_at_ms,
            check_pid,
        ) {
            ProbeOutcome::PidReused => return Ok(None),
            ProbeOutcome::Gone => return Err(()),
            ProbeOutcome::Alive => {}
        }
        Ok(Some(send_group_or_fallback(
            ops_kill.as_ref(),
            req.pid,
            SignalKind::Kill,
            req.fallback_to_pid,
        )))
    })
    .await
    .map_err(|_| Error::from_reason("Unix process cleanup worker failed"))?;

    match kill_outcome {
        Err(()) => result.exited = true,
        Ok(None) => result.pid_reused = true,
        Ok(Some(SendOutcome::SignalledGroup)) => result.signalled_kill = true,
        Ok(Some(SendOutcome::SignalledPidFallback)) => {
            result.signalled_kill = true;
            result.used_pid_fallback = true;
        }
        Ok(Some(SendOutcome::AlreadyGone)) => result.exited = true,
        Ok(Some(SendOutcome::PermissionDenied)) => result.permission_denied = true,
    }

    Ok(result)
}

#[cfg(unix)]
struct RealUnixGroupOps;

#[cfg(unix)]
impl UnixGroupOps for RealUnixGroupOps {
    fn self_pid(&self) -> u32 {
        std::process::id()
    }

    fn self_pgid(&self) -> Option<u32> {
        let pgid = unsafe { libc::getpgrp() };
        u32::try_from(pgid).ok().filter(|&v| v > 0)
    }

    fn read_identity(&self, pid: u32) -> Option<UnixProcessIdentity> {
        super::read_unix_process_identity_sync(pid)
    }

    fn send_signal(&self, target: i32, signal: SignalKind) -> std::result::Result<(), i32> {
        let sig = match signal {
            SignalKind::Term => libc::SIGTERM,
            SignalKind::Kill => libc::SIGKILL,
        };
        let rc = unsafe { libc::kill(target as libc::pid_t, sig) };
        if rc == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EPERM))
        }
    }

    fn probe_alive(&self, target: i32) -> bool {
        unsafe { libc::kill(target as libc::pid_t, 0) == 0 }
    }
}

async fn execute_unix_group_kill_platform(
    req: ValidatedUnixKillGroupRequest,
    cancel_rx: oneshot::Receiver<()>,
) -> Result<NativeUnixKillGroupResult> {
    #[cfg(unix)]
    {
        execute_unix_group_kill(std::sync::Arc::new(RealUnixGroupOps), req, cancel_rx).await
    }
    #[cfg(not(unix))]
    {
        let _ = (req, cancel_rx);
        Err(Error::from_reason(
            "Unix process group cleanup is only supported on Unix",
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    const FAKE_ESRCH: i32 = {
        #[cfg(unix)]
        {
            libc::ESRCH
        }
        #[cfg(not(unix))]
        {
            3
        }
    };

    const FAKE_EPERM: i32 = {
        #[cfg(unix)]
        {
            libc::EPERM
        }
        #[cfg(not(unix))]
        {
            1
        }
    };

    struct FakeUnixOps {
        self_pid: u32,
        self_pgid: Option<u32>,
        state: Mutex<FakeState>,
    }

    struct FakeState {
        identity: Option<UnixProcessIdentity>,
        group_alive: bool,
        pid_alive: bool,
        group_error: Option<i32>,
        pid_error: Option<i32>,
        signals: Vec<(i32, SignalKind)>,
        exit_on_term: bool,
        reuse_after_term: Option<UnixProcessIdentity>,
    }

    impl FakeUnixOps {
        fn new(identity: Option<UnixProcessIdentity>) -> Arc<Self> {
            Arc::new(Self {
                self_pid: 500,
                self_pgid: Some(500),
                state: Mutex::new(FakeState {
                    identity,
                    group_alive: true,
                    pid_alive: true,
                    group_error: None,
                    pid_error: None,
                    signals: Vec::new(),
                    exit_on_term: false,
                    reuse_after_term: None,
                }),
            })
        }

        fn signals(&self) -> Vec<(i32, SignalKind)> {
            self.state.lock().unwrap().signals.clone()
        }
    }

    impl UnixGroupOps for FakeUnixOps {
        fn self_pid(&self) -> u32 {
            self.self_pid
        }

        fn self_pgid(&self) -> Option<u32> {
            self.self_pgid
        }

        fn read_identity(&self, _pid: u32) -> Option<UnixProcessIdentity> {
            self.state.lock().unwrap().identity
        }

        fn send_signal(&self, target: i32, signal: SignalKind) -> std::result::Result<(), i32> {
            let mut st = self.state.lock().unwrap();
            if target < 0 {
                if let Some(err) = st.group_error {
                    return Err(err);
                }
                if !st.group_alive {
                    return Err(FAKE_ESRCH);
                }
                st.signals.push((target, signal));
                if signal == SignalKind::Term {
                    if st.exit_on_term {
                        st.group_alive = false;
                        st.pid_alive = false;
                    }
                    if let Some(reused) = st.reuse_after_term.take() {
                        st.identity = Some(reused);
                    }
                } else {
                    st.group_alive = false;
                    st.pid_alive = false;
                }
                Ok(())
            } else {
                if let Some(err) = st.pid_error {
                    return Err(err);
                }
                if !st.pid_alive {
                    return Err(FAKE_ESRCH);
                }
                st.signals.push((target, signal));
                if signal == SignalKind::Kill || st.exit_on_term {
                    st.pid_alive = false;
                }
                Ok(())
            }
        }

        fn probe_alive(&self, target: i32) -> bool {
            let st = self.state.lock().unwrap();
            if target < 0 {
                st.group_alive
            } else {
                st.pid_alive
            }
        }
    }

    #[test]
    fn tree_signals_verify_exact_identity_and_protect_self_and_groups() {
        use crate::process_tree::NativeProcessRowInput;
        let identity = UnixProcessIdentity {
            started_at_ms: 12345.0,
            pgid: 700,
            dead: false,
        };
        let ops = FakeUnixOps::new(Some(identity));
        let row = NativeProcessRowInput {
            pid: 701.0,
            ppid: 700.0,
            pgid: 700.0,
            started_at: 12345.0,
            command: None,
        };
        let mut errors = Vec::new();
        let verify =
            |errors: &mut Vec<_>| tree::verified_members(ops.as_ref(), vec![row.clone()], errors);
        assert_eq!(verify(&mut errors).len(), 1);
        for changed in [
            UnixProcessIdentity {
                started_at_ms: 12346.0,
                ..identity
            },
            UnixProcessIdentity {
                pgid: 701,
                ..identity
            },
            UnixProcessIdentity {
                dead: true,
                ..identity
            },
        ] {
            ops.state.lock().unwrap().identity = Some(changed);
            assert!(verify(&mut errors).is_empty());
        }
        tree::send_verified(
            ops.as_ref(),
            vec![0.0, -1.0, 1.0, -500.0, 500.0, f64::NAN, 0.5, -700.0],
            SignalKind::Term,
            &mut errors,
        );
        assert_eq!(ops.signals(), vec![(-700, SignalKind::Term)]);
        assert!(errors.is_empty());
    }

    #[test]
    fn validates_unix_pid_and_start_time() {
        assert!(
            validate_request(&NativeUnixKillGroupRequest {
                pid: 1234.0,
                grace_ms: 100,
                force_only: None,
                term_only: None,
                expected_started_at_ms: Some(1_700_000_000_000.0),
                fallback_to_pid: Some(true),
            })
            .is_ok()
        );
        assert!(
            validate_request(&NativeUnixKillGroupRequest {
                pid: f64::from(i32::MAX) + 1.0,
                grace_ms: 100,
                force_only: None,
                term_only: None,
                expected_started_at_ms: None,
                fallback_to_pid: None,
            })
            .is_err()
        );
        assert!(
            validate_request(&NativeUnixKillGroupRequest {
                pid: 100.0,
                grace_ms: 100,
                force_only: None,
                term_only: None,
                expected_started_at_ms: Some(-1.0),
                fallback_to_pid: None,
            })
            .is_err()
        );
    }

    #[tokio::test]
    async fn protects_pid_one_self_pid_and_self_pgid() {
        for protected_pid in [1u32, 500u32] {
            let ops = FakeUnixOps::new(Some(UnixProcessIdentity {
                started_at_ms: 100_000.0,
                pgid: protected_pid,
                dead: false,
            }));
            let (_tx, rx) = oneshot::channel();
            let res = execute_unix_group_kill(
                Arc::clone(&ops),
                ValidatedUnixKillGroupRequest {
                    pid: protected_pid,
                    grace_ms: 50,
                    force_only: true,
                    term_only: false,
                    expected_started_at_ms: None,
                    fallback_to_pid: true,
                },
                rx,
            )
            .await
            .unwrap();
            assert_eq!(res, NativeUnixKillGroupResult::default());
            assert!(ops.signals().is_empty());
        }
    }

    #[tokio::test]
    async fn escalates_term_to_kill_after_grace_and_exits_early_when_term_succeeds() {
        let ops_early = FakeUnixOps::new(Some(UnixProcessIdentity {
            started_at_ms: 100_000.0,
            pgid: 900,
            dead: false,
        }));
        ops_early.state.lock().unwrap().exit_on_term = true;
        let (_tx1, rx1) = oneshot::channel();
        let res_early = execute_unix_group_kill(
            Arc::clone(&ops_early),
            ValidatedUnixKillGroupRequest {
                pid: 900,
                grace_ms: 500,
                force_only: false,
                term_only: false,
                expected_started_at_ms: Some(100_500.0),
                fallback_to_pid: true,
            },
            rx1,
        )
        .await
        .unwrap();
        assert!(res_early.signalled_term);
        assert!(!res_early.signalled_kill);
        assert!(res_early.exited);
        assert_eq!(ops_early.signals(), vec![(-900, SignalKind::Term)]);

        let ops_stubborn = FakeUnixOps::new(Some(UnixProcessIdentity {
            started_at_ms: 100_000.0,
            pgid: 901,
            dead: false,
        }));
        let (_tx2, rx2) = oneshot::channel();
        let res_stubborn = execute_unix_group_kill(
            Arc::clone(&ops_stubborn),
            ValidatedUnixKillGroupRequest {
                pid: 901,
                grace_ms: 20,
                force_only: false,
                term_only: false,
                expected_started_at_ms: Some(100_000.0),
                fallback_to_pid: true,
            },
            rx2,
        )
        .await
        .unwrap();
        assert!(res_stubborn.signalled_term);
        assert!(res_stubborn.signalled_kill);
        assert_eq!(
            ops_stubborn.signals(),
            vec![(-901, SignalKind::Term), (-901, SignalKind::Kill)]
        );
    }

    #[tokio::test]
    async fn aborts_on_cancellation_and_pid_reuse_before_sigkill() {
        // Cancellation during grace wait prevents SIGKILL.
        let ops_cancel = FakeUnixOps::new(Some(UnixProcessIdentity {
            started_at_ms: 100_000.0,
            pgid: 902,
            dead: false,
        }));
        let (tx, rx) = oneshot::channel();
        let task = tokio::spawn(execute_unix_group_kill(
            Arc::clone(&ops_cancel),
            ValidatedUnixKillGroupRequest {
                pid: 902,
                grace_ms: 2_000,
                force_only: false,
                term_only: false,
                expected_started_at_ms: Some(100_000.0),
                fallback_to_pid: false,
            },
            rx,
        ));
        tokio::time::sleep(Duration::from_millis(15)).await;
        let _ = tx.send(());
        let res_cancel = task.await.unwrap().unwrap();
        assert!(res_cancel.signalled_term);
        assert!(!res_cancel.signalled_kill);
        assert!(res_cancel.cancelled);
        assert_eq!(ops_cancel.signals(), vec![(-902, SignalKind::Term)]);

        // PID reuse detected before SIGTERM refuses all signals.
        let ops_reused = FakeUnixOps::new(Some(UnixProcessIdentity {
            started_at_ms: 200_000.0,
            pgid: 903,
            dead: false,
        }));
        let (_tx2, rx2) = oneshot::channel();
        let res_reused = execute_unix_group_kill(
            Arc::clone(&ops_reused),
            ValidatedUnixKillGroupRequest {
                pid: 903,
                grace_ms: 20,
                force_only: false,
                term_only: false,
                expected_started_at_ms: Some(100_000.0),
                fallback_to_pid: true,
            },
            rx2,
        )
        .await
        .unwrap();
        assert!(res_reused.pid_reused);
        assert!(!res_reused.signalled_term);
        assert!(ops_reused.signals().is_empty());

        // PID reuse during grace period refuses SIGKILL.
        let ops_race = FakeUnixOps::new(Some(UnixProcessIdentity {
            started_at_ms: 100_000.0,
            pgid: 904,
            dead: false,
        }));
        ops_race.state.lock().unwrap().reuse_after_term = Some(UnixProcessIdentity {
            started_at_ms: 110_000.0,
            pgid: 904,
            dead: false,
        });
        let (_tx3, rx3) = oneshot::channel();
        let res_race = execute_unix_group_kill(
            Arc::clone(&ops_race),
            ValidatedUnixKillGroupRequest {
                pid: 904,
                grace_ms: 20,
                force_only: false,
                term_only: false,
                expected_started_at_ms: Some(100_000.0),
                fallback_to_pid: true,
            },
            rx3,
        )
        .await
        .unwrap();
        assert!(res_race.signalled_term);
        assert!(res_race.pid_reused);
        assert!(!res_race.signalled_kill);
        assert_eq!(ops_race.signals(), vec![(-904, SignalKind::Term)]);
    }

    #[tokio::test]
    async fn supports_pid_fallback_force_only_term_only_and_eperm() {
        // Group ESRCH falls back to direct PID when enabled.
        let ops_fb = FakeUnixOps::new(Some(UnixProcessIdentity {
            started_at_ms: 100_000.0,
            pgid: 500,
            dead: false,
        }));
        ops_fb.state.lock().unwrap().group_alive = false;
        let (_tx1, rx1) = oneshot::channel();
        let res_fb = execute_unix_group_kill(
            Arc::clone(&ops_fb),
            ValidatedUnixKillGroupRequest {
                pid: 905,
                grace_ms: 0,
                force_only: true,
                term_only: false,
                expected_started_at_ms: Some(100_000.0),
                fallback_to_pid: true,
            },
            rx1,
        )
        .await
        .unwrap();
        assert!(res_fb.signalled_kill);
        assert!(res_fb.used_pid_fallback);
        assert_eq!(ops_fb.signals(), vec![(905, SignalKind::Kill)]);

        // term_only sends only SIGTERM without escalating to SIGKILL.
        let ops_term = FakeUnixOps::new(Some(UnixProcessIdentity {
            started_at_ms: 100_000.0,
            pgid: 906,
            dead: false,
        }));
        let (_tx2, rx2) = oneshot::channel();
        let res_term = execute_unix_group_kill(
            Arc::clone(&ops_term),
            ValidatedUnixKillGroupRequest {
                pid: 906,
                grace_ms: 0,
                force_only: false,
                term_only: true,
                expected_started_at_ms: Some(100_000.0),
                fallback_to_pid: false,
            },
            rx2,
        )
        .await
        .unwrap();
        assert!(res_term.signalled_term);
        assert!(!res_term.signalled_kill);
        assert_eq!(ops_term.signals(), vec![(-906, SignalKind::Term)]);

        // EPERM is surfaced without panicking.
        let ops_eperm = FakeUnixOps::new(Some(UnixProcessIdentity {
            started_at_ms: 100_000.0,
            pgid: 907,
            dead: false,
        }));
        ops_eperm.state.lock().unwrap().group_error = Some(FAKE_EPERM);
        let (_tx3, rx3) = oneshot::channel();
        let res_eperm = execute_unix_group_kill(
            Arc::clone(&ops_eperm),
            ValidatedUnixKillGroupRequest {
                pid: 907,
                grace_ms: 10,
                force_only: false,
                term_only: false,
                expected_started_at_ms: None,
                fallback_to_pid: false,
            },
            rx3,
        )
        .await
        .unwrap();
        assert!(res_eperm.permission_denied);
        assert!(!res_eperm.signalled_term);
        assert!(!res_eperm.signalled_kill);
    }
}
