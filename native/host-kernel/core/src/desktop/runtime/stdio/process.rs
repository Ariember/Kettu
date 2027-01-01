//! Safe direct child-process launch and process-tree termination for `runtime::stdio`.

use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::time::Instant;
#[cfg(not(windows))]
use std::{thread, time::Duration};

use super::super::pi::{self, PiMcpLaunch};
use super::super::{DriverResult, Turn};

pub(in crate::desktop::runtime) fn validate_turn(turn: &Turn) -> DriverResult<()> {
    validate_turn_for_platform(turn, cfg!(windows))
}

pub(super) fn validate_turn_for_platform(turn: &Turn, is_windows: bool) -> DriverResult<()> {
    if turn.program.as_os_str().is_empty()
        || path_contains_nul(&turn.program)
        || path_contains_newline(&turn.program)
    {
        return Err("invalid_request");
    }

    if is_windows {
        let program_text = turn.program.to_string_lossy();
        if is_windows_device_path_str(&program_text) {
            return Err("invalid_request");
        }
        // Rust's std::process::Command implicitly routes .bat/.cmd files through cmd.exe;
        // refuse shell-backed batch shims before spawning anything.
        if is_windows_batch_shim_str(&program_text) {
            return Err("unsafe_executable");
        }
    }

    if turn.args.iter().any(|arg| arg.contains('\0')) {
        return Err("invalid_request");
    }

    if turn.cwd.as_os_str().is_empty() || path_contains_nul(&turn.cwd) {
        return Err("invalid_request");
    }
    if is_windows {
        let cwd_text = turn.cwd.to_string_lossy();
        if is_windows_device_path_str(&cwd_text) {
            return Err("invalid_request");
        }
    }

    let cwd_meta = std::fs::metadata(&turn.cwd).map_err(|_| "invalid_request")?;
    if !cwd_meta.is_dir() {
        return Err("invalid_request");
    }

    if let Ok(program_meta) = std::fs::metadata(&turn.program)
        && program_meta.is_dir()
    {
        return Err("invalid_request");
    }

    Ok(())
}

pub(super) fn is_windows_batch_shim_str(raw: &str) -> bool {
    let trimmed = raw.trim_end_matches([' ', '\t', '.']);
    if trimmed.is_empty() {
        return false;
    }
    let base_start = trimmed
        .rfind(['/', '\\'])
        .map(|idx| idx + 1)
        .unwrap_or_else(|| {
            let bytes = trimmed.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                2
            } else {
                0
            }
        });
    let base = &trimmed[base_start..];
    let lower = base.to_ascii_lowercase();
    lower.ends_with(".bat") || lower.ends_with(".cmd")
}

pub(super) fn is_windows_device_path_str(raw: &str) -> bool {
    let normalized = raw.replace('/', "\\").to_ascii_lowercase();
    normalized.starts_with(r"\\.\")
        || normalized.starts_with(r"\??\")
        || normalized.starts_with(r"\\?\pipe\")
}

#[cfg(windows)]
fn path_contains_nul(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().any(|unit| unit == 0)
}

#[cfg(unix)]
fn path_contains_nul(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().contains(&0)
}

#[cfg(not(any(windows, unix)))]
fn path_contains_nul(path: &Path) -> bool {
    path.to_string_lossy().contains('\0')
}

#[cfg(windows)]
fn path_contains_newline(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .any(|unit| unit == u16::from(b'\r') || unit == u16::from(b'\n'))
}

#[cfg(unix)]
fn path_contains_newline(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str()
        .as_bytes()
        .iter()
        .any(|&b| b == b'\r' || b == b'\n')
}

#[cfg(not(any(windows, unix)))]
fn path_contains_newline(path: &Path) -> bool {
    path.to_string_lossy().contains(['\r', '\n'])
}

pub(super) struct ChildGuard {
    child: Child,
    #[cfg(windows)]
    job: Option<crate::pty::windows_job::WindowsJobGroup>,
    cached_status: Option<ExitStatus>,
    reaped: bool,
    _pi_mcp: Option<PiMcpLaunch>,
    _provider: Option<crate::desktop::providers::ProcessConfig>,
}

impl ChildGuard {
    pub(super) fn spawn(turn: &Turn) -> DriverResult<Self> {
        let pi_mcp = if turn.agent == "pi" && !turn.mcp_servers.is_empty() {
            Some(pi::prepare_mcp_launch(turn)?)
        } else {
            None
        };

        let mut cmd = Command::new(&turn.program);
        super::super::apply_environment(&mut cmd, &turn.environment);
        let provider = turn
            .provider
            .as_ref()
            .map(|p| p.configure_process(&turn.agent, turn.model.as_deref(), &mut cmd))
            .transpose()?;
        let split = turn
            .args
            .iter()
            .position(|a| a == "--")
            .unwrap_or(turn.args.len());
        cmd.args(&turn.args[..split]);
        if let Some(config) = &provider {
            cmd.args(&config.args);
        }
        if let Some(launch) = &pi_mcp {
            cmd.args(&launch.extra_args);
            for (key, value) in &launch.extra_env {
                cmd.env(key, value);
            }
        }
        cmd.args(&turn.args[split..]);
        cmd.current_dir(&turn.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        #[cfg(windows)]
        let job = {
            use std::os::windows::process::CommandExt;
            cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
            crate::pty::windows_job::WindowsJobGroup::create().map_err(|_| "spawn_failed")?
        };

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: `setpgid(0, 0)` is async-signal-safe and isolates the child tree for cleanup.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setpgid(0, 0) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }

        #[allow(unused_mut)]
        let mut child = cmd.spawn().map_err(|_| "spawn_failed")?;
        #[allow(unused_mut)]
        let (mut cached_status, mut reaped) = (None, false);

        #[cfg(windows)]
        let job = {
            use std::os::windows::io::AsRawHandle;
            match job.assign_process(child.as_raw_handle()) {
                Ok(()) => Some(job),
                Err(_) => match child.try_wait() {
                    Ok(Some(status)) => {
                        cached_status = Some(status);
                        reaped = true;
                        None
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err("spawn_failed");
                    }
                },
            }
        };

        Ok(Self {
            child,
            #[cfg(windows)]
            job,
            cached_status,
            reaped,
            _pi_mcp: pi_mcp,
            _provider: provider,
        })
    }

    pub(super) fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    pub(super) fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    pub(super) fn wait_until(&mut self, deadline: Instant) -> Option<ExitStatus> {
        if let Some(status) = self.cached_status.take() {
            return Some(status);
        }
        if self.reaped {
            return None;
        }
        let status = wait_child_until(&mut self.child, deadline);
        if status.is_some() {
            self.reaped = true;
        }
        status
    }

    #[cfg(windows)]
    pub(super) fn terminate_job_only(&self) {
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
    }

    pub(super) fn terminate_and_reap(&mut self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
        #[cfg(unix)]
        if !self.reaped {
            let pid = self.child.id();
            if let Ok(pgid) = i32::try_from(pid)
                && pgid > 0
            {
                // SAFETY: Child was placed in its own process group (`pgid == pid`) in pre_exec
                // and has not been reaped yet, so the process group ID cannot have been recycled.
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            }
        }
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.terminate_and_reap();
    }
}

#[cfg(windows)]
fn wait_child_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    if let Ok(Some(status)) = child.try_wait() {
        return Some(status);
    }
    let wait_ms = deadline
        .saturating_duration_since(Instant::now())
        .as_millis()
        .min((u32::MAX - 1) as u128) as u32;
    if wait_ms > 0 {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: `child` owns a live Windows process handle for this call.
        if unsafe { WaitForSingleObject(child.as_raw_handle(), wait_ms) } == WAIT_OBJECT_0 {
            return child.wait().ok();
        }
    }
    child.try_wait().ok().flatten()
}

#[cfg(not(windows))]
fn wait_child_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    let mut sleep_ms = 1u64;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return child.try_wait().ok().flatten();
        }
        thread::sleep(remaining.min(Duration::from_millis(sleep_ms)));
        sleep_ms = (sleep_ms * 2).min(15);
    }
}
