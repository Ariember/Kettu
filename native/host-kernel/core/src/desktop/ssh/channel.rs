//! Native SSH and WSL channels for an already-installed Oinas daemon.
//!
//! Connects to a running Oinas daemon over:
//! - An explicitly bound managed server with every jump and endpoint pinned in the vault.
//! - OpenSSH (`ssh -T -a -x -o BatchMode=yes ... -W 127.0.0.1:<port> -- <target>`)
//!   with optional one-shot `kettu ssh-setup` bootstrap verification, or
//! - Local Windows WSL (`wsl.exe -d <distro> --cd ~ --exec sh -c "... exec \"$k\" bridge <port>"`)
//!   with optional one-shot `wslSetupScript` bootstrap verification.
//!
//! Security and lifecycle invariants:
//! - Guards `-W` / `bridge <port>` strictly to daemon loopback (`127.0.0.1` / `::1`, `1..=65535`)
//!   using `crate::transport::ssh` validation helpers.
//! - Rejects unbound raw credentials before any subprocess or filesystem side effect.
//! - Never falls back to `needs_host` and never runs a second transport after side effects.
//! - Long-lived bounded duplex I/O via `Mutex`/`Condvar` (no busy loops), generation isolation via
//!   [`ChannelManager`], sanitized early errors/stderr tails, and process-tree reaping on `Drop`.

mod argv;
mod process;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::transport::ssh::{
    DEFAULT_EXIT_DRAIN_MS, DEFAULT_STDERR_BYTES, is_loopback_forward_target,
};

use argv::{
    CLOSE_GRACE_MS, DAEMON_NOT_RUNNING_EXIT, DEFAULT_LAST_LINES, SETUP_TIMEOUT_MS,
    ValidatedSshTarget, ValidatedWslTarget, build_ssh_forward_spec, build_ssh_setup_spec,
    build_wsl_forward_spec, build_wsl_setup_spec, classify_ssh_problem, classify_wsl_problem,
    decode_canonical_x25519_key, parse_setup_report, parse_wsl_setup_report,
    sanitize_channel_detail, setup_script, validate_device, validate_ssh_target,
    validate_wsl_target, wsl_setup_script,
};
use process::{DuplexProcess, run_one_shot};

pub use process::CancelToken;

const DEFAULT_WRITE_TIMEOUT_MS: u64 = 15_000;
const DEFAULT_IO_BUFFER_BYTES: usize = 256 * 1024;
const DEFAULT_BOOTSTRAP_MAX_OUTPUT_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportKind {
    Ssh,
    Wsl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopbackHost {
    Ipv4,
    Ipv6,
}

/// Validated daemon loopback address (`127.0.0.1:<port>` or `[::1]:<port>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoopbackTarget {
    pub host: LoopbackHost,
    pub port: u16,
}

impl LoopbackTarget {
    pub fn ipv4(port: u16) -> Result<Self, ChannelError> {
        if port == 0 {
            return Err(ChannelError::InvalidRequest("invalid_loopback_port"));
        }
        Ok(Self {
            host: LoopbackHost::Ipv4,
            port,
        })
    }

    pub fn ipv6(port: u16) -> Result<Self, ChannelError> {
        if port == 0 {
            return Err(ChannelError::InvalidRequest("invalid_loopback_port"));
        }
        Ok(Self {
            host: LoopbackHost::Ipv6,
            port,
        })
    }

    /// Parses a loopback host (`127.0.0.1` or `::1`) and non-zero port, matching
    /// `formatLoopbackForward` in `src/remote-host/native-ssh.ts` and
    /// `validateWslLoopbackAddress` in `src/remote-host/native-wsl.ts`.
    pub fn parse(host: &str, port: u16) -> Result<Self, ChannelError> {
        if port == 0 {
            return Err(ChannelError::InvalidRequest("invalid_loopback_port"));
        }
        match host {
            "127.0.0.1" => Ok(Self {
                host: LoopbackHost::Ipv4,
                port,
            }),
            "::1" => Ok(Self {
                host: LoopbackHost::Ipv6,
                port,
            }),
            _ => Err(ChannelError::InvalidRequest("invalid_loopback_host")),
        }
    }

    pub fn format_ssh_forward(&self) -> String {
        match self.host {
            LoopbackHost::Ipv4 => format!("127.0.0.1:{}", self.port),
            LoopbackHost::Ipv6 => format!("[::1]:{}", self.port),
        }
    }
}

/// Unbound credentials are rejected before any subprocess or filesystem side effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsupportedAuthKind {
    Password,
    KeyPassphrase,
    ManagedPrivateKey,
    KeyboardInteractive,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SshAuthMode {
    /// OpenSSH config (`~/.ssh/config`), authorized keys, and system agent (`BatchMode=yes`).
    #[default]
    ConfigOrAgent,
    /// Specific local identity file passed to `ssh` via `-i <path> -o IdentitiesOnly=yes`.
    AuthorizedKeyFile { path: String },
    /// System or custom SSH agent socket (`SSH_AUTH_SOCK`).
    Agent { socket_path: Option<String> },
    /// Only a saved, explicitly selected vault route can authenticate using managed credentials.
    Managed(super::binding::ManagedRoute),
    /// Explicitly unsupported credential mode; fails closed with `needs_host` before side effects.
    Unsupported(UnsupportedAuthKind),
}

/// Executable and prefix arguments for spawning `ssh` or `wsl.exe` (overridable in tests).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessProgram {
    pub command: String,
    pub args: Vec<String>,
    pub env: Option<BTreeMap<String, String>>,
}

impl ProcessProgram {
    pub fn system_ssh() -> Self {
        Self {
            command: "ssh".to_owned(),
            args: Vec::new(),
            env: None,
        }
    }

    pub fn system_wsl() -> Self {
        Self {
            command: super::wsl::resolve_wsl_executable(),
            args: Vec::new(),
            env: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshTarget {
    pub target: String,
    pub ssh_port: Option<u16>,
    pub identity_file: Option<String>,
    pub auth: SshAuthMode,
    pub config_file: Option<PathBuf>,
    pub user_known_hosts_files: Vec<PathBuf>,
    pub program: Option<ProcessProgram>,
}

impl SshTarget {
    pub fn new(target: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            ssh_port: None,
            identity_file: None,
            auth: SshAuthMode::ConfigOrAgent,
            config_file: None,
            user_known_hosts_files: Vec::new(),
            program: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WslTarget {
    pub distro: String,
    pub program: Option<ProcessProgram>,
}

impl WslTarget {
    pub fn new(distro: impl Into<String>) -> Self {
        Self {
            distro: distro.into(),
            program: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChannelTarget {
    Ssh(SshTarget),
    Wsl(WslTarget),
}

/// Client device metadata sent to `kettu ssh-setup` when bootstrapping an installed daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshDevice {
    pub public_key: String,
    pub name: String,
    pub kind: String,
    pub platform: String,
    pub model: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectMode {
    /// Open the loopback forward directly to an already-known daemon port.
    Direct { target: LoopbackTarget },
    /// Run `kettu ssh-setup` over SSH/WSL to verify the already-installed daemon (optionally
    /// registering `device` and pinning `expected_public_key`), then open the loopback forward.
    Bootstrap {
        device: Option<SshDevice>,
        expected_public_key: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelConfig {
    pub bootstrap_timeout: Duration,
    pub write_timeout: Duration,
    pub close_grace: Duration,
    pub exit_drain: Duration,
    pub max_read_buffer_bytes: usize,
    pub max_write_buffer_bytes: usize,
    pub max_stderr_bytes: usize,
    pub max_bootstrap_output_bytes: usize,
}

impl Default for ChannelConfig {
    fn default() -> Self {
        Self {
            bootstrap_timeout: Duration::from_millis(SETUP_TIMEOUT_MS),
            write_timeout: Duration::from_millis(DEFAULT_WRITE_TIMEOUT_MS),
            close_grace: Duration::from_millis(CLOSE_GRACE_MS),
            exit_drain: Duration::from_millis(u64::from(DEFAULT_EXIT_DRAIN_MS)),
            max_read_buffer_bytes: DEFAULT_IO_BUFFER_BYTES,
            max_write_buffer_bytes: DEFAULT_IO_BUFFER_BYTES,
            max_stderr_bytes: DEFAULT_STDERR_BYTES,
            max_bootstrap_output_bytes: DEFAULT_BOOTSTRAP_MAX_OUTPUT_BYTES,
        }
    }
}

#[derive(Clone)]
pub struct ConnectRequest {
    pub target: ChannelTarget,
    pub mode: ConnectMode,
    pub config: ChannelConfig,
    pub cancel: Option<CancelToken>,
}

impl ConnectRequest {
    pub fn direct(target: ChannelTarget, loopback: LoopbackTarget) -> Self {
        Self {
            target,
            mode: ConnectMode::Direct { target: loopback },
            config: ChannelConfig::default(),
            cancel: None,
        }
    }

    pub fn bootstrap(
        target: ChannelTarget,
        device: Option<SshDevice>,
        expected_public_key: Option<String>,
    ) -> Self {
        Self {
            target,
            mode: ConnectMode::Bootstrap {
                device,
                expected_public_key,
            },
            config: ChannelConfig::default(),
            cancel: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSystem {
    pub os: String,
    pub arch: String,
}

/// Authenticated daemon metadata returned by `kettu ssh-setup`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DaemonHostInfo {
    /// First 32 hex chars of SHA-256 of the canonical 32-byte X25519 public key.
    pub host_id: String,
    /// Canonical base64-encoded 32-byte X25519 public key.
    pub public_key: String,
    pub name: String,
    pub platform: String,
    pub version: String,
    pub port: u16,
    pub service: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DaemonBootstrap {
    pub system: Option<RemoteSystem>,
    pub version: Option<String>,
    pub host: Option<DaemonHostInfo>,
    pub service: Option<bool>,
    pub systemd: Option<bool>,
    pub failed_exit: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionInfo {
    pub generation: u64,
    pub transport: TransportKind,
    pub pid: u32,
    pub loopback: LoopbackTarget,
    pub bootstrap: Option<DaemonBootstrap>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshProblem {
    Missing,
    Unreachable,
    Auth,
    HostUnknown,
    HostChanged,
    Forwarding,
    Refused,
}

impl SshProblem {
    pub const fn failure_code(self) -> &'static str {
        match self {
            Self::Missing => "ssh_missing",
            Self::Unreachable => "ssh_unreachable",
            Self::Auth => "ssh_auth",
            Self::HostUnknown => "ssh_host_unknown",
            Self::HostChanged => "ssh_host_changed",
            Self::Forwarding => "ssh_forwarding",
            Self::Refused => "ssh_not_running",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WslProblem {
    Missing,
    NotFound,
    Uninitialized,
    UnsupportedVersion,
    Refused,
}

impl WslProblem {
    pub const fn failure_code(self) -> &'static str {
        match self {
            Self::Missing => "wsl_missing",
            Self::NotFound => "wsl_not_found",
            Self::Uninitialized => "wsl_uninitialized",
            Self::UnsupportedVersion => "wsl_unsupported",
            Self::Refused => "wsl_not_running",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportProblem {
    Ssh(SshProblem),
    Wsl(WslProblem),
}

impl TransportProblem {
    pub const fn failure_code(self) -> &'static str {
        match self {
            Self::Ssh(problem) => problem.failure_code(),
            Self::Wsl(problem) => problem.failure_code(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExitSummary {
    pub code: Option<i32>,
    pub problem: Option<TransportProblem>,
    /// Sanitized trailing stderr diagnostics (secrets and control characters redacted).
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecvEvent {
    Data(Vec<u8>),
    Timeout,
    Eof(ExitSummary),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChannelError {
    /// Credential requires Node host / interactive sign-in; safe to fall back to `needs_host`
    /// because zero subprocess or filesystem side effects have occurred.
    UnsupportedCredential(UnsupportedAuthKind),
    UnsupportedPlatform,
    InvalidRequest(&'static str),
    Cancelled,
    TimedOut {
        stage: &'static str,
        detail: String,
    },
    StaleGeneration {
        active: u64,
        requested: u64,
    },
    NoActiveConnection,
    ExecutableMissing {
        transport: TransportKind,
        detail: String,
    },
    SpawnFailed {
        transport: TransportKind,
        detail: String,
    },
    DaemonNotInstalled {
        transport: TransportKind,
        detail: String,
    },
    DaemonNotRunning {
        transport: TransportKind,
        detail: String,
    },
    HostKeyMismatch,
    BootstrapFailed {
        transport: TransportKind,
        code: Option<i32>,
        problem: Option<TransportProblem>,
        detail: String,
    },
    BrokenPipe,
    Closed,
}

impl ChannelError {
    /// True ONLY when zero side effects occurred and delegating to the Node host is safe.
    pub const fn can_fallback_to_host(&self) -> bool {
        matches!(self, Self::UnsupportedCredential(_))
    }

    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnsupportedCredential(_) => "needs_host",
            Self::UnsupportedPlatform => "unsupported_platform",
            Self::InvalidRequest(_) => "invalid_request",
            Self::Cancelled => "cancelled",
            Self::TimedOut { .. } => "timeout",
            Self::StaleGeneration { .. } => "stale_generation",
            Self::NoActiveConnection => "not_connected",
            Self::ExecutableMissing {
                transport: TransportKind::Ssh,
                ..
            } => "ssh_missing",
            Self::ExecutableMissing {
                transport: TransportKind::Wsl,
                ..
            } => "wsl_missing",
            Self::SpawnFailed {
                transport: TransportKind::Ssh,
                ..
            } => "ssh_failed",
            Self::SpawnFailed {
                transport: TransportKind::Wsl,
                ..
            } => "wsl_failed",
            Self::DaemonNotInstalled {
                transport: TransportKind::Ssh,
                ..
            } => "ssh_not_installed",
            Self::DaemonNotInstalled {
                transport: TransportKind::Wsl,
                ..
            } => "wsl_not_installed",
            Self::DaemonNotRunning {
                transport: TransportKind::Ssh,
                ..
            } => "ssh_not_running",
            Self::DaemonNotRunning {
                transport: TransportKind::Wsl,
                ..
            } => "wsl_not_running",
            Self::HostKeyMismatch => "other_host",
            Self::BootstrapFailed {
                problem: Some(problem),
                ..
            } => problem.failure_code(),
            Self::BootstrapFailed {
                transport: TransportKind::Ssh,
                ..
            } => "ssh_failed",
            Self::BootstrapFailed {
                transport: TransportKind::Wsl,
                ..
            } => "wsl_failed",
            Self::BrokenPipe => "broken_pipe",
            Self::Closed => "closed",
        }
    }
}

enum ValidatedTarget {
    Ssh(ValidatedSshTarget),
    Managed(super::binding::ManagedRoute),
    Wsl(ValidatedWslTarget),
}

struct ValidatedConnectRequest {
    target: ValidatedTarget,
    mode: ConnectMode,
    config: ChannelConfig,
}

fn validate_connect_request(
    request: &ConnectRequest,
    is_windows: bool,
) -> Result<ValidatedConnectRequest, ChannelError> {
    let target = match &request.target {
        ChannelTarget::Ssh(
            ssh @ SshTarget {
                auth: SshAuthMode::Managed(route),
                ..
            },
        ) => {
            if ssh.target != route.target
                || ssh.ssh_port.unwrap_or(22) != route.ssh_port
                || ssh.identity_file.is_some()
                || ssh.config_file.is_some()
                || ssh.program.is_some()
                || !ssh.user_known_hosts_files.is_empty()
                || !matches!(request.mode, ConnectMode::Direct { target } if target.host == LoopbackHost::Ipv4 && target.port == route.daemon_port)
            {
                return Err(ChannelError::InvalidRequest("invalid_managed_route"));
            }
            ValidatedTarget::Managed(route.clone())
        }
        ChannelTarget::Ssh(ssh) => ValidatedTarget::Ssh(validate_ssh_target(ssh, is_windows)?),
        ChannelTarget::Wsl(wsl) => ValidatedTarget::Wsl(validate_wsl_target(wsl, is_windows)?),
    };

    match &request.mode {
        ConnectMode::Direct { target: loopback } => {
            if loopback.port == 0 {
                return Err(ChannelError::InvalidRequest("invalid_loopback_port"));
            }
            if !is_loopback_forward_target(&loopback.format_ssh_forward(), false) {
                return Err(ChannelError::InvalidRequest("invalid_loopback_target"));
            }
        }
        ConnectMode::Bootstrap {
            device,
            expected_public_key,
        } => {
            if let Some(dev) = device {
                validate_device(dev)?;
            }
            if let Some(expected) = expected_public_key
                && decode_canonical_x25519_key(expected).is_none()
            {
                return Err(ChannelError::InvalidRequest("invalid_expected_public_key"));
            }
        }
    }

    Ok(ValidatedConnectRequest {
        target,
        mode: request.mode.clone(),
        config: request.config.clone(),
    })
}

fn start_validated(
    validated: ValidatedConnectRequest,
    generation: u64,
    cancel: Option<&CancelToken>,
) -> Result<DaemonChannel, ChannelError> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(ChannelError::Cancelled);
    }

    let (loopback, bootstrap) = match validated.mode {
        ConnectMode::Direct { target } => (target, None),
        ConnectMode::Bootstrap {
            device,
            expected_public_key,
        } => {
            let (setup_spec, script, transport) = match &validated.target {
                ValidatedTarget::Managed(_) => {
                    return Err(ChannelError::InvalidRequest("invalid_managed_route"));
                }
                ValidatedTarget::Ssh(ssh) => (
                    build_ssh_setup_spec(ssh)?,
                    setup_script(device.as_ref())?,
                    TransportKind::Ssh,
                ),
                ValidatedTarget::Wsl(wsl) => (
                    build_wsl_setup_spec(wsl)?,
                    wsl_setup_script(device.as_ref())?,
                    TransportKind::Wsl,
                ),
            };

            let run = run_one_shot(
                &setup_spec,
                script.into_bytes(),
                validated.config.bootstrap_timeout,
                validated.config.max_bootstrap_output_bytes,
                validated.config.exit_drain,
                cancel,
            )?;

            // Side effects (subprocess spawn / optional device registration) have occurred;
            // never fall back to `needs_host` or run a second transport from this point on.
            let combined_diag = if run.stderr.is_empty() {
                run.stdout.as_str()
            } else {
                run.stderr.as_str()
            };
            let detail = sanitize_channel_detail(combined_diag, DEFAULT_LAST_LINES);

            match transport {
                TransportKind::Ssh => {
                    let problem = if run.code == Some(255) {
                        classify_ssh_problem(&run.stderr).map(TransportProblem::Ssh)
                    } else {
                        None
                    };
                    if problem.is_some() || run.code == Some(255) || run.code.is_none() {
                        return Err(ChannelError::BootstrapFailed {
                            transport,
                            code: run.code,
                            problem,
                            detail,
                        });
                    }
                }
                TransportKind::Wsl => {
                    let combined = format!("{}\n{}", run.stdout, run.stderr);
                    let problem = if run.code == Some(0) {
                        None
                    } else {
                        classify_wsl_problem(&combined).map(TransportProblem::Wsl)
                    };
                    if problem.is_some() || run.code.is_none() {
                        return Err(ChannelError::BootstrapFailed {
                            transport,
                            code: run.code,
                            problem,
                            detail: sanitize_channel_detail(&combined, DEFAULT_LAST_LINES),
                        });
                    }
                }
            }

            let report = match transport {
                TransportKind::Ssh => parse_setup_report(&run.stdout),
                TransportKind::Wsl => parse_wsl_setup_report(&run.stdout),
            };

            let Some(ref host_info) = report.host else {
                if report.failed_exit == Some(DAEMON_NOT_RUNNING_EXIT) {
                    return Err(ChannelError::DaemonNotRunning { transport, detail });
                }
                if report.version.is_none() {
                    return Err(ChannelError::DaemonNotInstalled { transport, detail });
                }
                return Err(ChannelError::BootstrapFailed {
                    transport,
                    code: run.code,
                    problem: None,
                    detail,
                });
            };

            if let Some(ref expected) = expected_public_key
                && host_info.public_key != *expected
            {
                return Err(ChannelError::HostKeyMismatch);
            }

            let loopback = LoopbackTarget::ipv4(host_info.port)?;
            (loopback, Some(report))
        }
    };

    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(ChannelError::Cancelled);
    }

    let (process, transport) = match &validated.target {
        ValidatedTarget::Managed(route) => (
            DuplexProcess::managed(route.clone(), &validated.config, cancel)?,
            TransportKind::Ssh,
        ),
        ValidatedTarget::Ssh(ssh) => (
            DuplexProcess::spawn(
                &build_ssh_forward_spec(ssh, loopback)?,
                &validated.config,
                cancel,
            )?,
            TransportKind::Ssh,
        ),
        ValidatedTarget::Wsl(wsl) => (
            DuplexProcess::spawn(
                &build_wsl_forward_spec(wsl, loopback)?,
                &validated.config,
                cancel,
            )?,
            TransportKind::Wsl,
        ),
    };
    let info = ConnectionInfo {
        generation,
        transport,
        pid: process.pid(),
        loopback,
        bootstrap,
    };

    Ok(DaemonChannel {
        info,
        write_timeout: validated.config.write_timeout,
        process,
    })
}

/// Live OpenSSH or WSL duplex byte channel to a running Oinas daemon.
///
/// Automatically terminates and reaps the child process tree on `Drop`.
pub struct DaemonChannel {
    info: ConnectionInfo,
    write_timeout: Duration,
    process: DuplexProcess,
}

impl DaemonChannel {
    pub fn start(request: ConnectRequest) -> Result<Self, ChannelError> {
        let validated = validate_connect_request(&request, cfg!(windows))?;
        start_validated(validated, 1, request.cancel.as_ref())
    }

    pub fn info(&self) -> &ConnectionInfo {
        &self.info
    }

    pub fn generation(&self) -> u64 {
        self.info.generation
    }

    pub fn bootstrap(&self) -> Option<&DaemonBootstrap> {
        self.info.bootstrap.as_ref()
    }

    pub fn send(&self, bytes: &[u8]) -> Result<(), ChannelError> {
        self.process.send(bytes, self.write_timeout)
    }

    pub fn send_with_timeout(&self, bytes: &[u8], timeout: Duration) -> Result<(), ChannelError> {
        self.process.send(bytes, timeout)
    }

    pub fn end_send(&self) {
        self.process.end_stdin();
    }

    pub fn recv(&self, timeout: Duration) -> Result<RecvEvent, ChannelError> {
        self.process.recv(timeout)
    }

    pub fn stderr_tail(&self) -> String {
        self.process.stderr_tail()
    }

    pub fn try_exit_status(&self) -> Option<ExitSummary> {
        self.process.try_exit_summary()
    }

    pub fn cancel(&self) {
        self.process.cancel();
    }

    pub fn close(self) -> ExitSummary {
        self.process.close(true)
    }

    fn close_graceful(&self) -> ExitSummary {
        self.process.close(true)
    }

    fn close_force(&self) -> ExitSummary {
        self.process.close(false)
    }
}

struct ActiveSlot {
    generation: u64,
    channel: Arc<DaemonChannel>,
}

struct ManagerState {
    generation: u64,
    inflight_cancel: Option<CancelToken>,
    active: Option<ActiveSlot>,
}

/// Generation-isolated single-connection manager for the desktop broker.
///
/// Starting a new connection supersedes and cancels/closes any prior generation; stale
/// generations can never send, receive, inspect, or close a newer connection.
pub struct ChannelManager {
    state: Mutex<ManagerState>,
}

impl Default for ChannelManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelManager {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(ManagerState {
                generation: 0,
                inflight_cancel: None,
                active: None,
            }),
        }
    }

    pub fn active_generation(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .generation
    }

    /// Validates `request` before side effects, supersedes any prior generation, connects,
    /// and returns the new generation's [`ConnectionInfo`].
    pub fn start(&self, request: ConnectRequest) -> Result<ConnectionInfo, ChannelError> {
        // Pre-flight validation happens before advancing generation or disturbing an existing
        // connection, so unsupported credentials or invalid arguments cause zero side effects.
        let validated = validate_connect_request(&request, cfg!(windows))?;
        if request
            .cancel
            .as_ref()
            .is_some_and(CancelToken::is_cancelled)
        {
            return Err(ChannelError::Cancelled);
        }

        let gen_cancel = CancelToken::new();
        let _caller_link = request.cancel.as_ref().and_then(|caller| {
            let forward = gen_cancel.clone();
            caller.on_cancel(move || forward.cancel())
        });

        let (my_gen, prev_cancel, prev_slot) = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(next_gen) = state.generation.checked_add(1) else {
                return Err(ChannelError::InvalidRequest("generation_overflow"));
            };
            state.generation = next_gen;
            let my_gen = state.generation;
            let prev_cancel = state.inflight_cancel.replace(gen_cancel.clone());
            let prev_slot = state.active.take();
            (my_gen, prev_cancel, prev_slot)
        };

        if let Some(prev) = prev_cancel {
            prev.cancel();
        }
        if let Some(prev) = prev_slot {
            let prev_for_cancel = Arc::clone(&prev.channel);
            let _prev_cancel_guard = gen_cancel.on_cancel(move || prev_for_cancel.cancel());
            let _ = prev.channel.close_graceful();
        }

        if gen_cancel.is_cancelled() {
            return Err(self.superseded_or_cancelled(my_gen, request.cancel.as_ref()));
        }

        let channel = match start_validated(validated, my_gen, Some(&gen_cancel)) {
            Ok(ch) => ch,
            Err(err) => {
                let active = {
                    let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                    if state.generation == my_gen {
                        state.inflight_cancel = None;
                    }
                    state.generation
                };
                if err == ChannelError::Cancelled
                    && active != my_gen
                    && !request
                        .cancel
                        .as_ref()
                        .is_some_and(CancelToken::is_cancelled)
                {
                    return Err(ChannelError::StaleGeneration {
                        active,
                        requested: my_gen,
                    });
                }
                return Err(err);
            }
        };

        let info = channel.info().clone();
        let superseded = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.generation != my_gen || gen_cancel.is_cancelled() {
                Some(state.generation)
            } else {
                state.inflight_cancel = None;
                state.active = Some(ActiveSlot {
                    generation: my_gen,
                    channel: Arc::new(channel),
                });
                return Ok(info);
            }
        };

        // Superseded or cancelled before installation: reap immediately and never leak the child.
        let _ = channel.close_force();
        if request
            .cancel
            .as_ref()
            .is_some_and(CancelToken::is_cancelled)
        {
            return Err(ChannelError::Cancelled);
        }
        let active = superseded.unwrap_or(my_gen);
        if active != my_gen {
            Err(ChannelError::StaleGeneration {
                active,
                requested: my_gen,
            })
        } else {
            Err(ChannelError::Cancelled)
        }
    }

    fn superseded_or_cancelled(
        &self,
        requested: u64,
        caller_cancel: Option<&CancelToken>,
    ) -> ChannelError {
        if caller_cancel.is_some_and(CancelToken::is_cancelled) {
            return ChannelError::Cancelled;
        }
        let active = self.active_generation();
        if active != requested {
            ChannelError::StaleGeneration { active, requested }
        } else {
            ChannelError::Cancelled
        }
    }

    fn resolve_active(&self, generation: u64) -> Result<Arc<DaemonChannel>, ChannelError> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.generation != generation {
            return Err(ChannelError::StaleGeneration {
                active: state.generation,
                requested: generation,
            });
        }
        state
            .active
            .as_ref()
            .filter(|slot| slot.generation == generation)
            .map(|slot| Arc::clone(&slot.channel))
            .ok_or(ChannelError::NoActiveConnection)
    }

    pub fn info(&self, generation: u64) -> Result<ConnectionInfo, ChannelError> {
        Ok(self.resolve_active(generation)?.info().clone())
    }

    pub fn send(&self, generation: u64, bytes: &[u8]) -> Result<(), ChannelError> {
        self.resolve_active(generation)?.send(bytes)
    }

    pub fn send_with_timeout(
        &self,
        generation: u64,
        bytes: &[u8],
        timeout: Duration,
    ) -> Result<(), ChannelError> {
        self.resolve_active(generation)?
            .send_with_timeout(bytes, timeout)
    }

    pub fn end_send(&self, generation: u64) -> Result<(), ChannelError> {
        self.resolve_active(generation)?.end_send();
        Ok(())
    }

    pub fn recv(&self, generation: u64, timeout: Duration) -> Result<RecvEvent, ChannelError> {
        self.resolve_active(generation)?.recv(timeout)
    }

    pub fn stderr_tail(&self, generation: u64) -> Result<String, ChannelError> {
        Ok(self.resolve_active(generation)?.stderr_tail())
    }

    pub fn try_exit_status(&self, generation: u64) -> Result<Option<ExitSummary>, ChannelError> {
        Ok(self.resolve_active(generation)?.try_exit_status())
    }

    /// Cancels any in-flight connect attempt and active connection immediately.
    pub fn cancel_current(&self) {
        let (inflight, active) = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            (
                state.inflight_cancel.take(),
                state.active.as_ref().map(|slot| Arc::clone(&slot.channel)),
            )
        };
        if let Some(token) = inflight {
            token.cancel();
        }
        if let Some(channel) = active {
            channel.cancel();
        }
    }

    /// Closes the connection only if `generation` is still the current generation.
    pub fn close(&self, generation: u64) -> Result<Option<ExitSummary>, ChannelError> {
        let (inflight, slot) = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.generation != generation {
                return Err(ChannelError::StaleGeneration {
                    active: state.generation,
                    requested: generation,
                });
            }
            (state.inflight_cancel.take(), state.active.take())
        };
        if let Some(token) = inflight {
            token.cancel();
        }
        Ok(slot.map(|active| active.channel.close_graceful()))
    }

    /// Closes and reaps whatever connection or in-flight bootstrap is currently active.
    pub fn close_current(&self) -> Option<ExitSummary> {
        let (inflight, slot) = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.generation = state.generation.saturating_add(1);
            (state.inflight_cancel.take(), state.active.take())
        };
        if let Some(token) = inflight {
            token.cancel();
        }
        slot.map(|active| active.channel.close_graceful())
    }
}

impl Drop for ChannelManager {
    fn drop(&mut self) {
        let (inflight, slot) = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            (state.inflight_cancel.take(), state.active.take())
        };
        if let Some(token) = inflight {
            token.cancel();
        }
        if let Some(active) = slot {
            let _ = active.channel.close_force();
        }
    }
}
