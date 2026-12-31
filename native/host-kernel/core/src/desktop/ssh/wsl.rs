//! Native Windows WSL distribution discovery for `hosts.wslDistros`.
//!
//! Mirrors `src/host-services/wsl-distros.ts`, `src/remote-host/wsl-program.ts`,
//! `src/remote-host/native-wsl.ts`, and `native/desktop/preview/live-host-wsl.ts`.
//!
//! Security and reliability invariants:
//! - Resolves `wsl.exe` strictly from `%SystemRoot%\System32\wsl.exe` (or `%WINDIR%`,
//!   falling back to `C:\Windows\System32\wsl.exe`); never looks up a workspace-local binary.
//! - Runs only fixed allowlisted discovery arguments (`--list --verbose` and
//!   `--list --running --quiet`) directly with no shell interpolation.
//! - Hides console windows (`CREATE_NO_WINDOW`) and binds the child tree to a Windows Job
//!   Object (`KILL_ON_JOB_CLOSE`) so timeouts, buffer overflows, cancellations, or drops
//!   never leave residual `wsl.exe` processes.
//! - Decodes both UTF-16LE (with or without BOM) and UTF-8 output, handles localized Windows
//!   headers and state words, filters internal container runtime distros, and redacts any
//!   sensitive markers from projected fields.

use std::collections::HashSet;
use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::transport::ssh::BoundedOutput;

use super::config::is_local_absolute_config_path;
use super::vault::utf16_len;

/// Wall-clock limit for a single `wsl.exe` discovery invocation.
pub(crate) const WSL_LIST_TIMEOUT_MS: u64 = 10_000;
/// Maximum buffered bytes per stdout/stderr pipe for `wsl.exe` discovery.
pub(crate) const WSL_PROBE_MAX_BUFFER: usize = 1024 * 1024;

const MAX_WSL_DISTRO_UTF16: usize = 255;
const MAX_DISTROS: usize = 100;
const MAX_LABEL_CHARS: usize = 128;
const MAX_DETAIL_CHARS: usize = 512;
const POLL_INTERVAL: Duration = Duration::from_millis(10);

const PROBE_LIST_VERBOSE_ARGS: &[&str] = &["--list", "--verbose"];
const PROBE_LIST_RUNNING_QUIET_ARGS: &[&str] = &["--list", "--running", "--quiet"];

const INTERNAL_DISTROS: &[&str] = &[
    "docker-desktop",
    "docker-desktop-data",
    "rancher-desktop",
    "rancher-desktop-data",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KnownWslHost {
    pub(crate) id: String,
    pub(crate) distro: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WslDistro {
    pub(crate) name: String,
    pub(crate) state: &'static str,
    pub(crate) version: u8,
    pub(crate) is_default: bool,
    pub(crate) host_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WslDiscoveryClass {
    NoDistros,
    WslMissing,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct WslProbeOutput {
    pub(crate) code: Option<i32>,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) missing: bool,
    pub(crate) timed_out: bool,
    pub(crate) cancelled: bool,
    pub(crate) max_buffer_exceeded: bool,
    pub(crate) spawn_error_message: Option<String>,
}

pub(crate) trait WslProbeRunner: Sync {
    fn run_probe(
        &self,
        program: &str,
        args: &[&str],
        timeout_ms: u64,
        max_buffer: usize,
        cancel: Option<&AtomicBool>,
    ) -> WslProbeOutput;
}

/// Real `wsl.exe` subprocess probe runner with hidden window, Job Object cleanup,
/// hard wall-clock timeout, bounded output, and cooperative cancellation.
pub(crate) struct StdWslProbeRunner;

impl WslProbeRunner for StdWslProbeRunner {
    fn run_probe(
        &self,
        program: &str,
        args: &[&str],
        timeout_ms: u64,
        max_buffer: usize,
        cancel: Option<&AtomicBool>,
    ) -> WslProbeOutput {
        if is_cancelled(cancel) {
            return WslProbeOutput {
                cancelled: true,
                ..WslProbeOutput::default()
            };
        }
        if !is_allowed_wsl_program(program) || !is_allowed_probe_args(args) {
            return WslProbeOutput {
                code: Some(1),
                spawn_error_message: Some("EINVAL: Invalid WSL discovery parameters".to_owned()),
                ..WslProbeOutput::default()
            };
        }

        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("WSL_UTF8", "1");

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: `setpgid(0, 0)` is async-signal-safe and isolates the child tree for cleanup.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setpgid(0, 0) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }

        let mut guard = match ChildTreeGuard::spawn(&mut cmd) {
            Ok(guard) => guard,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return WslProbeOutput {
                    missing: true,
                    ..WslProbeOutput::default()
                };
            }
            Err(err) => {
                return WslProbeOutput {
                    code: Some(1),
                    spawn_error_message: Some(sanitized_wsl_spawn_error(&err)),
                    ..WslProbeOutput::default()
                };
            }
        };

        let overflow = Arc::new(AtomicBool::new(false));
        let stdout_pipe = guard.take_stdout();
        let stderr_pipe = guard.take_stderr();
        let out_flag = Arc::clone(&overflow);
        let err_flag = Arc::clone(&overflow);
        let stdout_handle =
            thread::spawn(move || read_bounded_stream(stdout_pipe, max_buffer, out_flag));
        let stderr_handle =
            thread::spawn(move || read_bounded_stream(stderr_pipe, max_buffer, err_flag));

        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut timed_out = false;
        let mut cancelled = false;
        let mut max_buffer_exceeded = false;

        let exit_code = loop {
            if is_cancelled(cancel) {
                cancelled = true;
                guard.terminate_and_reap();
                break None;
            }
            if overflow.load(Ordering::Acquire) {
                max_buffer_exceeded = true;
                guard.terminate_and_reap();
                break None;
            }
            match guard.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        timed_out = true;
                        guard.terminate_and_reap();
                        break None;
                    }
                    thread::sleep(POLL_INTERVAL);
                }
                Err(_) => {
                    guard.terminate_and_reap();
                    break None;
                }
            }
        };

        let (stdout, stdout_trunc) = stdout_handle.join().unwrap_or_else(|_| (Vec::new(), false));
        let (stderr, stderr_trunc) = stderr_handle.join().unwrap_or_else(|_| (Vec::new(), false));
        let max_buffer_exceeded = max_buffer_exceeded || stdout_trunc || stderr_trunc;

        if cancelled {
            return WslProbeOutput {
                stdout,
                stderr,
                cancelled: true,
                ..WslProbeOutput::default()
            };
        }
        if timed_out {
            return WslProbeOutput {
                stdout,
                stderr,
                timed_out: true,
                ..WslProbeOutput::default()
            };
        }
        if max_buffer_exceeded {
            return WslProbeOutput {
                code: Some(1),
                stdout,
                stderr,
                max_buffer_exceeded: true,
                ..WslProbeOutput::default()
            };
        }
        WslProbeOutput {
            code: Some(exit_code.unwrap_or(1)),
            stdout,
            stderr,
            ..WslProbeOutput::default()
        }
    }
}

pub(crate) struct ChildTreeGuard {
    child: Child,
    #[cfg(windows)]
    job: Option<crate::pty::windows_job::WindowsJobGroup>,
    cached_status: Option<ExitStatus>,
    reaped: bool,
}

impl ChildTreeGuard {
    pub(crate) fn spawn(cmd: &mut Command) -> io::Result<Self> {
        #[allow(unused_mut)]
        let mut child = cmd.spawn()?;
        #[allow(unused_mut)]
        let (mut cached_status, mut reaped) = (None, false);

        #[cfg(windows)]
        let job = {
            use std::os::windows::io::AsRawHandle;
            let job = match crate::pty::windows_job::WindowsJobGroup::create() {
                Ok(job) => job,
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(err);
                }
            };
            match job.assign_process(child.as_raw_handle()) {
                Ok(()) => Some(job),
                Err(err) => match child.try_wait() {
                    Ok(Some(status)) => {
                        cached_status = Some(status);
                        reaped = true;
                        None
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(err);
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
        })
    }

    pub(crate) fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
        self.child.stdout.take()
    }

    pub(crate) fn take_stderr(&mut self) -> Option<std::process::ChildStderr> {
        self.child.stderr.take()
    }

    pub(crate) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.cached_status.take() {
            return Ok(Some(status));
        }
        if self.reaped {
            return Ok(None);
        }
        match self.child.try_wait()? {
            Some(status) => {
                self.reaped = true;
                Ok(Some(status))
            }
            None => Ok(None),
        }
    }

    pub(crate) fn terminate_and_reap(&mut self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
        #[cfg(unix)]
        if !self.reaped {
            if let Ok(pgid) = libc::pid_t::try_from(self.child.id())
                && pgid > 0
            {
                // SAFETY: Child was placed in its own process group in pre_exec.
                unsafe {
                    let _ = libc::kill(-pgid, libc::SIGKILL);
                    let _ = libc::kill(pgid, libc::SIGKILL);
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

impl Drop for ChildTreeGuard {
    fn drop(&mut self) {
        if !self.reaped {
            self.terminate_and_reap();
        }
    }
}

pub(crate) fn read_bounded_stream<R: Read>(
    pipe: Option<R>,
    limit: usize,
    overflow: Arc<AtomicBool>,
) -> (Vec<u8>, bool) {
    let Some(mut reader) = pipe else {
        return (Vec::new(), false);
    };
    let mut out = BoundedOutput::new(limit);
    let mut buf = [0u8; 8 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                out.append(&buf[..n]);
                if out.truncated {
                    overflow.store(true, Ordering::Release);
                    break;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    (out.bytes, out.truncated)
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Acquire))
}

fn is_allowed_wsl_program(program: &str) -> bool {
    if program.is_empty() || program.contains(['\0', '\r', '\n']) {
        return false;
    }
    #[cfg(windows)]
    if std::path::Path::new(program)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
    {
        return false;
    }
    true
}

fn is_allowed_probe_args(args: &[&str]) -> bool {
    args == PROBE_LIST_VERBOSE_ARGS || args == PROBE_LIST_RUNNING_QUIET_ARGS
}

fn sanitized_wsl_spawn_error(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "ENOENT: WSL executable not found".to_owned(),
        io::ErrorKind::PermissionDenied => {
            "EACCES: Permission denied starting WSL executable".to_owned()
        }
        io::ErrorKind::InvalidInput => "EINVAL: Invalid WSL process parameters".to_owned(),
        kind => match error.raw_os_error() {
            Some(os_code) => format!("EIO: Failed to start WSL process ({kind:?}, os {os_code})"),
            None => format!("EIO: Failed to start WSL process ({kind:?})"),
        },
    }
}

/// Resolves the system `wsl.exe` path strictly under `%SystemRoot%` or `%WINDIR%`,
/// falling back to `C:\Windows\System32\wsl.exe`.
pub(crate) fn resolve_wsl_executable() -> String {
    let sys_root = std::env::var("SystemRoot").ok();
    let windir = std::env::var("WINDIR").ok();
    resolve_wsl_executable_from(sys_root.as_deref(), windir.as_deref())
}

pub(crate) fn resolve_wsl_executable_from(
    system_root: Option<&str>,
    windir: Option<&str>,
) -> String {
    let candidate = system_root
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| windir.map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or(r"C:\Windows");
    let normalized = candidate.replace('/', "\\");
    let root = if is_local_absolute_config_path(&normalized, true) {
        normalized.as_str()
    } else {
        r"C:\Windows"
    };
    let trimmed = root.trim_end_matches('\\');
    format!(r"{trimmed}\System32\wsl.exe")
}

/// Decodes raw stdout/stderr from `wsl.exe` (UTF-16LE with/without BOM or UTF-8).
pub(crate) fn decode_wsl_output(data: &[u8]) -> String {
    if data.is_empty() {
        return String::new();
    }
    let has_utf16_le_bom = data.len() >= 2 && data[0] == 0xff && data[1] == 0xfe;
    let has_nul = data.contains(&0);
    if has_utf16_le_bom || has_nul {
        decode_utf16le(data)
    } else {
        let decoded = String::from_utf8_lossy(data);
        normalize_wsl_text(&decoded)
    }
}

fn decode_utf16le(data: &[u8]) -> String {
    let mut units = Vec::with_capacity(data.len() / 2);
    for pair in data.chunks_exact(2) {
        units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    let decoded = String::from_utf16_lossy(&units);
    normalize_wsl_text(&decoded)
}

fn normalize_wsl_text(raw: &str) -> String {
    let stripped = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let mut out = String::with_capacity(stripped.len());
    let mut chars = stripped.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\0' => {}
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                out.push('\n');
            }
            other => out.push(other),
        }
    }
    out
}

pub(crate) fn is_internal_wsl_distro(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    INTERNAL_DISTROS.contains(&lower.as_str())
}

pub(crate) fn parse_wsl_distro_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    if name.is_empty() || utf16_len(name) > MAX_WSL_DISTRO_UTF16 || name.starts_with('-') {
        return None;
    }
    if raw
        .chars()
        .any(|ch| matches!(ch as u32, 0x00..=0x1f | 0x7f))
    {
        return None;
    }
    Some(name.to_owned())
}

pub(crate) fn classify_wsl_discovery_output(output: &str) -> Option<WslDiscoveryClass> {
    if output.is_empty() {
        return None;
    }
    let lower = output.to_lowercase();
    if lower.contains("has no installed distributions")
        || output.contains("没有已安装的分发")
        || output.contains("沒有已安裝的發佈版本")
        || output.contains("インストールされているディストリビューションはありません")
        || output.contains("설치된 배포판이 없습니다")
    {
        return Some(WslDiscoveryClass::NoDistros);
    }
    if lower.contains("not recognized as an internal or external command")
        || lower.contains("wsl is not installed")
        || lower.contains("windows subsystem for linux has no")
        || lower.contains("0x8007019e")
        || lower.contains("0x80040326")
    {
        return Some(WslDiscoveryClass::WslMissing);
    }
    None
}

pub(crate) fn parse_wsl_quiet_list(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for raw_line in text.split('\n') {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(parsed) = parse_wsl_distro_name(trimmed) {
            names.push(parsed);
        }
    }
    names
}

pub(crate) fn parse_wsl_verbose_output(
    text: &str,
    running_names: Option<&HashSet<String>>,
) -> Vec<WslDistro> {
    let mut distros = Vec::new();
    let mut seen = HashSet::new();
    for line in text.split('\n') {
        let Some((is_default, raw_name, raw_state, version)) = parse_verbose_row(line) else {
            continue;
        };
        let Some(name) = parse_wsl_distro_name(raw_name) else {
            continue;
        };
        if is_internal_wsl_distro(&name) {
            continue;
        }
        if !seen.insert(name.to_lowercase()) {
            continue;
        }
        let state = classify_wsl_state(raw_state, running_names, &name);
        distros.push(WslDistro {
            name,
            state,
            version,
            is_default,
            host_id: None,
        });
    }
    distros
}

fn split_first_double_whitespace(body: &str) -> Option<(&str, &str)> {
    let mut run_start: Option<usize> = None;
    let mut run_chars = 0usize;
    for (idx, ch) in body.char_indices() {
        if ch.is_whitespace() {
            if run_start.is_none() {
                run_start = Some(idx);
                run_chars = 1;
            } else {
                run_chars += 1;
            }
        } else {
            if let Some(start) = run_start
                && run_chars >= 2
            {
                let left = body[..start].trim();
                let right = body[idx..].trim();
                if !left.is_empty() && !right.is_empty() {
                    return Some((left, right));
                }
            }
            run_start = None;
            run_chars = 0;
        }
    }
    None
}

fn parse_verbose_row(line: &str) -> Option<(bool, &str, &str, u8)> {
    let trimmed_end = line.trim_end();
    if trimmed_end.trim().is_empty() {
        return None;
    }
    let version = match trimmed_end.chars().next_back()? {
        '1' => 1u8,
        '2' => 2u8,
        _ => return None,
    };
    let without_version = &trimmed_end[..trimmed_end.len() - 1];
    if !without_version
        .chars()
        .next_back()
        .is_some_and(char::is_whitespace)
    {
        return None;
    }
    let before_version = without_version.trim_end();
    let after_leading = before_version.trim_start();
    let leading_ws_count = before_version[..before_version.len() - after_leading.len()]
        .chars()
        .count();

    let (is_default, after_star, ws_after_star) =
        if let Some(rest) = after_leading.strip_prefix('*') {
            let body = rest.trim_start();
            let ws = rest[..rest.len() - body.len()].chars().count();
            (true, body, ws)
        } else {
            (false, after_leading, leading_ws_count)
        };
    if after_star.is_empty() {
        return None;
    }

    if ws_after_star >= 1
        && let Some((raw_name, raw_state)) = split_first_double_whitespace(after_star)
    {
        return Some((is_default, raw_name, raw_state, version));
    }

    let mut parts = after_star.split_whitespace();
    let raw_name = parts.next()?;
    let raw_state = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    Some((is_default, raw_name, raw_state, version))
}

fn classify_wsl_state(
    raw: &str,
    running_names: Option<&HashSet<String>>,
    name: &str,
) -> &'static str {
    if let Some(running) = running_names
        && running.contains(&name.to_lowercase())
    {
        return "running";
    }
    match raw.trim().to_lowercase().as_str() {
        "running" | "正在运行" | "実行中" | "실행 중" | "wird ausgeführt" | "en cours" => {
            "running"
        }
        "stopped" | "已停止" | "停止" | "중지됨" | "beendet" | "arrêté" => "stopped",
        "installing" | "正在安装" | "インストール中" | "설치 중" => "installing",
        _ => {
            if running_names.is_some() {
                "stopped"
            } else {
                "other"
            }
        }
    }
}

/// Discovers local WSL distributions using the real system `wsl.exe` on Windows.
pub(crate) fn list_wsl_distros_system(
    known: &[KnownWslHost],
    cancel: Option<&AtomicBool>,
) -> Value {
    if !cfg!(windows) {
        return project_failed_reply("unsupported_platform", None);
    }
    let program = resolve_wsl_executable();
    list_wsl_distros_with_runner(true, &program, known, &StdWslProbeRunner, cancel)
}

/// Discovers local WSL distributions with an injectable runner and platform flag.
pub(crate) fn list_wsl_distros_with_runner(
    is_windows: bool,
    program: &str,
    known: &[KnownWslHost],
    runner: &dyn WslProbeRunner,
    cancel: Option<&AtomicBool>,
) -> Value {
    if !is_windows {
        return project_failed_reply("unsupported_platform", None);
    }
    if is_cancelled(cancel) {
        return project_failed_reply("failed", Some("WSL discovery cancelled"));
    }

    let verbose = runner.run_probe(
        program,
        PROBE_LIST_VERBOSE_ARGS,
        WSL_LIST_TIMEOUT_MS,
        WSL_PROBE_MAX_BUFFER,
        cancel,
    );
    if verbose.missing {
        return project_failed_reply("wsl_missing", None);
    }
    if verbose.cancelled || is_cancelled(cancel) {
        return project_failed_reply("failed", Some("WSL discovery cancelled"));
    }

    let stdout_text = decode_wsl_output(&verbose.stdout);
    let stderr_text = decode_wsl_output(&verbose.stderr);
    let combined = format!("{stdout_text}\n{stderr_text}").trim().to_owned();

    if verbose.timed_out {
        let detail = if combined.is_empty() {
            "Timed out waiting for wsl.exe"
        } else {
            &combined
        };
        return project_failed_reply("failed", Some(detail));
    }
    if verbose.max_buffer_exceeded {
        let detail = if combined.is_empty() {
            "wsl.exe output exceeded limit"
        } else {
            &combined
        };
        return project_failed_reply("failed", Some(detail));
    }

    if verbose.code != Some(0) {
        match classify_wsl_discovery_output(&combined) {
            Some(WslDiscoveryClass::NoDistros) => return project_ok_reply(&[]),
            Some(WslDiscoveryClass::WslMissing) => {
                return project_failed_reply("wsl_missing", Some(&combined));
            }
            None => {
                let raw_detail = if !combined.is_empty() {
                    combined.as_str()
                } else {
                    verbose.spawn_error_message.as_deref().unwrap_or("")
                };
                return project_failed_reply("failed", Some(raw_detail));
            }
        }
    }

    if classify_wsl_discovery_output(&stdout_text) == Some(WslDiscoveryClass::NoDistros) {
        return project_ok_reply(&[]);
    }

    let mut distros = parse_wsl_verbose_output(&stdout_text, None);
    if distros.iter().any(|d| d.state == "other") {
        let running = runner.run_probe(
            program,
            PROBE_LIST_RUNNING_QUIET_ARGS,
            WSL_LIST_TIMEOUT_MS,
            WSL_PROBE_MAX_BUFFER,
            cancel,
        );
        if running.cancelled || is_cancelled(cancel) {
            return project_failed_reply("failed", Some("WSL discovery cancelled"));
        }
        if !running.timed_out && !running.max_buffer_exceeded && running.code == Some(0) {
            let running_names: HashSet<String> =
                parse_wsl_quiet_list(&decode_wsl_output(&running.stdout))
                    .into_iter()
                    .map(|name| name.to_lowercase())
                    .collect();
            distros = parse_wsl_verbose_output(&stdout_text, Some(&running_names));
        }
    }

    let annotated = annotate_and_sort_distros(distros, known);
    project_ok_reply(&annotated)
}

fn annotate_and_sort_distros(
    mut distros: Vec<WslDistro>,
    known: &[KnownWslHost],
) -> Vec<WslDistro> {
    for distro in &mut distros {
        let key = distro.name.to_lowercase();
        if let Some(existing) = known.iter().find(|host| host.distro.to_lowercase() == key) {
            distro.host_id = Some(existing.id.clone());
        }
    }
    distros.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| b.version.cmp(&a.version))
            .then_with(|| (b.state == "running").cmp(&(a.state == "running")))
            .then_with(|| {
                a.name
                    .to_lowercase()
                    .cmp(&b.name.to_lowercase())
                    .then_with(|| a.name.cmp(&b.name))
            })
    });
    distros
}

fn project_ok_reply(distros: &[WslDistro]) -> Value {
    let mut items = Vec::new();
    for entry in distros.iter().take(MAX_DISTROS) {
        let Some(name) = sanitize_wire_line(&entry.name, MAX_WSL_DISTRO_UTF16) else {
            continue;
        };
        let state = match entry.state {
            "running" | "stopped" | "installing" => entry.state,
            _ => "other",
        };
        let version = if entry.version >= 1 { entry.version } else { 1 };
        let mut obj = Map::new();
        obj.insert("name".to_owned(), Value::String(name));
        obj.insert("state".to_owned(), Value::String(state.to_owned()));
        obj.insert("version".to_owned(), Value::from(version));
        obj.insert("isDefault".to_owned(), Value::Bool(entry.is_default));
        if let Some(host_id) = entry
            .host_id
            .as_deref()
            .and_then(|id| sanitize_wire_line(id, MAX_LABEL_CHARS))
        {
            obj.insert("hostId".to_owned(), Value::String(host_id));
        }
        items.push(Value::Object(obj));
    }
    json!({
        "action": "wslDistros",
        "distros": {
            "state": "ok",
            "distros": items,
        }
    })
}

fn project_failed_reply(reason: &str, detail: Option<&str>) -> Value {
    let mut distros = Map::new();
    distros.insert("state".to_owned(), Value::String("failed".to_owned()));
    distros.insert("reason".to_owned(), Value::String(reason.to_owned()));
    if let Some(cleaned) = detail.and_then(sanitize_wire_detail) {
        distros.insert("detail".to_owned(), Value::String(cleaned));
    }
    json!({
        "action": "wslDistros",
        "distros": Value::Object(distros),
    })
}

fn sensitive_marker_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-")
            .expect("valid sensitive marker regex")
    })
}

fn has_sensitive_marker(value: &str) -> bool {
    sensitive_marker_regex().is_match(value)
}

fn slice_utf16(value: &str, max_units: usize) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for ch in value.chars() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        out.push(ch);
        units += len;
    }
    out
}

/// Sanitizes a single-line wire string, stripping control characters, collapsing whitespace,
/// rejecting sensitive key markers, and clamping to `max_chars` UTF-16 code units.
pub(crate) fn sanitize_wire_line(value: &str, max_chars: usize) -> Option<String> {
    if has_sensitive_marker(value) {
        return None;
    }
    let mut collapsed = String::with_capacity(value.len());
    let mut in_ws = true;
    for ch in value.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !in_ws {
                collapsed.push(' ');
                in_ws = true;
            }
        } else {
            collapsed.push(ch);
            in_ws = false;
        }
    }
    let trimmed = collapsed.trim_end();
    if trimmed.is_empty() || has_sensitive_marker(trimmed) {
        return None;
    }
    Some(slice_utf16(trimmed, max_chars))
}

/// Sanitizes a multiline diagnostic detail string, preserving `\n` and `\t`, stripping other
/// control characters, rejecting sensitive key markers, and clamping to 512 UTF-16 code units.
pub(crate) fn sanitize_wire_detail(value: &str) -> Option<String> {
    if has_sensitive_marker(value) {
        return None;
    }
    let normalized = value.replace("\r\n", "\n");
    let mut cleaned = String::with_capacity(normalized.len());
    for ch in normalized.chars() {
        if ch.is_control() && ch != '\n' && ch != '\t' {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || has_sensitive_marker(trimmed) {
        return None;
    }
    Some(slice_utf16(trimmed, MAX_DETAIL_CHARS))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn utf16le_bytes(text: &str, bom: bool) -> Vec<u8> {
        let mut out = Vec::new();
        if bom {
            out.extend_from_slice(&[0xff, 0xfe]);
        }
        for unit in text.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out
    }

    struct ScriptedRunner<F> {
        handler: F,
        calls: Mutex<Vec<Vec<String>>>,
    }

    impl<F> ScriptedRunner<F>
    where
        F: Fn(&str, &[&str], Option<&AtomicBool>) -> WslProbeOutput + Sync,
    {
        fn new(handler: F) -> Self {
            Self {
                handler,
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<Vec<String>> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl<F> WslProbeRunner for ScriptedRunner<F>
    where
        F: Fn(&str, &[&str], Option<&AtomicBool>) -> WslProbeOutput + Sync,
    {
        fn run_probe(
            &self,
            program: &str,
            args: &[&str],
            _timeout_ms: u64,
            _max_buffer: usize,
            cancel: Option<&AtomicBool>,
        ) -> WslProbeOutput {
            self.calls
                .lock()
                .unwrap()
                .push(args.iter().map(|s| (*s).to_owned()).collect());
            (self.handler)(program, args, cancel)
        }
    }

    #[test]
    fn resolve_wsl_executable_uses_system_root_and_rejects_untrusted_env() {
        assert_eq!(
            resolve_wsl_executable_from(Some(r"D:\Windows"), None),
            r"D:\Windows\System32\wsl.exe"
        );
        assert_eq!(
            resolve_wsl_executable_from(Some(r"D:\Windows\"), None),
            r"D:\Windows\System32\wsl.exe"
        );
        assert_eq!(
            resolve_wsl_executable_from(None, Some(r"E:\Win")),
            r"E:\Win\System32\wsl.exe"
        );
        assert_eq!(
            resolve_wsl_executable_from(None, None),
            r"C:\Windows\System32\wsl.exe"
        );
        // Reject relative, UNC, and control-char poisoned values.
        assert_eq!(
            resolve_wsl_executable_from(Some(r"\\attacker\share"), None),
            r"C:\Windows\System32\wsl.exe"
        );
        assert_eq!(
            resolve_wsl_executable_from(Some("."), None),
            r"C:\Windows\System32\wsl.exe"
        );
        assert_eq!(
            resolve_wsl_executable_from(Some("C:\\Win\nEvil"), None),
            r"C:\Windows\System32\wsl.exe"
        );
    }

    #[test]
    fn decodes_utf16le_with_and_without_bom_and_utf8() {
        let sample =
            "  NAME            STATE           VERSION\r\n* Ubuntu-24.04    Running         2\r\n";
        let expected = sample.replace("\r\n", "\n");
        assert_eq!(decode_wsl_output(&utf16le_bytes(sample, true)), expected);
        assert_eq!(decode_wsl_output(&utf16le_bytes(sample, false)), expected);
        assert_eq!(decode_wsl_output(sample.as_bytes()), expected);
        assert_eq!(decode_wsl_output(&[]), "");
    }

    #[test]
    fn parses_localized_verbose_and_quiet_lists_and_filters_internal_distros() {
        let output = [
            "  名称                    状态           版本",
            "* Ubuntu 24.04 LTS        正在运行       2",
            "  kali-linux              已停止         2",
            "  Debian-Old              已停止         1",
            "  ubuntu 24.04 lts        已停止         2",
            "  docker-desktop          正在运行       2",
            "  docker-desktop-data     已停止         2",
            "  rancher-desktop         已停止         2",
            "  rancher-desktop-data    已停止         2",
        ]
        .join("\n");

        let parsed = parse_wsl_verbose_output(&output, None);
        assert_eq!(
            parsed,
            vec![
                WslDistro {
                    name: "Ubuntu 24.04 LTS".to_owned(),
                    state: "running",
                    version: 2,
                    is_default: true,
                    host_id: None,
                },
                WslDistro {
                    name: "kali-linux".to_owned(),
                    state: "stopped",
                    version: 2,
                    is_default: false,
                    host_id: None,
                },
                WslDistro {
                    name: "Debian-Old".to_owned(),
                    state: "stopped",
                    version: 1,
                    is_default: false,
                    host_id: None,
                },
            ]
        );
        assert!(is_internal_wsl_distro("Docker-Desktop-Data"));
        assert_eq!(
            parse_wsl_quiet_list("Ubuntu\n\n-bad\n  Kali  \n"),
            vec!["Ubuntu".to_owned(), "Kali".to_owned()]
        );
    }

    #[test]
    fn non_windows_fails_closed_without_invoking_runner() {
        let runner = ScriptedRunner::new(|_, _, _| panic!("runner must not be called"));
        let reply =
            list_wsl_distros_with_runner(false, r"C:\Windows\System32\wsl.exe", &[], &runner, None);
        assert_eq!(
            reply,
            json!({
                "action": "wslDistros",
                "distros": {
                    "state": "failed",
                    "reason": "unsupported_platform"
                }
            })
        );
        assert!(runner.calls().is_empty());
    }

    #[test]
    fn reconciles_unknown_locale_states_annotates_known_hosts_and_sorts_deterministically() {
        let runner = ScriptedRunner::new(|_, args, _| {
            if args == PROBE_LIST_VERBOSE_ARGS {
                WslProbeOutput {
                    code: Some(0),
                    stdout: utf16le_bytes(
                        concat!(
                            "  NAAM          STATUS    VERSIE\r\n",
                            "  Zeta          Gestopt   2\r\n",
                            "  Legacy1       Actief    1\r\n",
                            "  Alpha         Actief    2\r\n",
                            "* Ubuntu-24.04  Gestopt   2\r\n",
                        ),
                        true,
                    ),
                    ..WslProbeOutput::default()
                }
            } else {
                WslProbeOutput {
                    code: Some(0),
                    stdout: utf16le_bytes("Alpha\r\nLegacy1\r\n", false),
                    ..WslProbeOutput::default()
                }
            }
        });
        let known = vec![KnownWslHost {
            id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
            distro: "ubuntu-24.04".to_owned(),
        }];

        let reply = list_wsl_distros_with_runner(
            true,
            r"C:\Windows\System32\wsl.exe",
            &known,
            &runner,
            None,
        );
        assert_eq!(
            runner.calls(),
            vec![
                vec!["--list".to_owned(), "--verbose".to_owned()],
                vec![
                    "--list".to_owned(),
                    "--running".to_owned(),
                    "--quiet".to_owned()
                ],
            ]
        );
        assert_eq!(
            reply,
            json!({
                "action": "wslDistros",
                "distros": {
                    "state": "ok",
                    "distros": [
                        {
                            "name": "Ubuntu-24.04",
                            "state": "stopped",
                            "version": 2,
                            "isDefault": true,
                            "hostId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                        },
                        {
                            "name": "Alpha",
                            "state": "running",
                            "version": 2,
                            "isDefault": false
                        },
                        {
                            "name": "Zeta",
                            "state": "stopped",
                            "version": 2,
                            "isDefault": false
                        },
                        {
                            "name": "Legacy1",
                            "state": "running",
                            "version": 1,
                            "isDefault": false
                        }
                    ]
                }
            })
        );
    }

    #[test]
    fn handles_missing_no_distros_timeout_overflow_cancel_and_sensitive_redaction() {
        let missing_runner = ScriptedRunner::new(|_, _, _| WslProbeOutput {
            missing: true,
            ..WslProbeOutput::default()
        });
        assert_eq!(
            list_wsl_distros_with_runner(
                true,
                r"C:\Windows\System32\wsl.exe",
                &[],
                &missing_runner,
                None,
            ),
            json!({
                "action": "wslDistros",
                "distros": { "state": "failed", "reason": "wsl_missing" }
            })
        );

        let no_distros_runner = ScriptedRunner::new(|_, _, _| WslProbeOutput {
            code: Some(1),
            stdout: utf16le_bytes(
                "适用于 Linux 的 Windows 子系统没有已安装的分发。\r\n",
                false,
            ),
            ..WslProbeOutput::default()
        });
        assert_eq!(
            list_wsl_distros_with_runner(
                true,
                r"C:\Windows\System32\wsl.exe",
                &[],
                &no_distros_runner,
                None,
            ),
            json!({
                "action": "wslDistros",
                "distros": { "state": "ok", "distros": [] }
            })
        );

        let missing_code_runner = ScriptedRunner::new(|_, _, _| WslProbeOutput {
            code: Some(1),
            stderr: b"Error: 0x8007019e".to_vec(),
            ..WslProbeOutput::default()
        });
        assert_eq!(
            list_wsl_distros_with_runner(
                true,
                r"C:\Windows\System32\wsl.exe",
                &[],
                &missing_code_runner,
                None,
            ),
            json!({
                "action": "wslDistros",
                "distros": {
                    "state": "failed",
                    "reason": "wsl_missing",
                    "detail": "Error: 0x8007019e"
                }
            })
        );

        let timeout_runner = ScriptedRunner::new(|_, _, _| WslProbeOutput {
            timed_out: true,
            ..WslProbeOutput::default()
        });
        assert_eq!(
            list_wsl_distros_with_runner(
                true,
                r"C:\Windows\System32\wsl.exe",
                &[],
                &timeout_runner,
                None,
            ),
            json!({
                "action": "wslDistros",
                "distros": {
                    "state": "failed",
                    "reason": "failed",
                    "detail": "Timed out waiting for wsl.exe"
                }
            })
        );

        let overflow_runner = ScriptedRunner::new(|_, _, _| WslProbeOutput {
            code: Some(1),
            max_buffer_exceeded: true,
            ..WslProbeOutput::default()
        });
        assert_eq!(
            list_wsl_distros_with_runner(
                true,
                r"C:\Windows\System32\wsl.exe",
                &[],
                &overflow_runner,
                None,
            ),
            json!({
                "action": "wslDistros",
                "distros": {
                    "state": "failed",
                    "reason": "failed",
                    "detail": "wsl.exe output exceeded limit"
                }
            })
        );

        // Sensitive key markers in failure stderr are stripped.
        let secret_runner = ScriptedRunner::new(|_, _, _| WslProbeOutput {
            code: Some(1),
            stderr: b"-----BEGIN OPENSSH PRIVATE KEY-----\nsecret".to_vec(),
            ..WslProbeOutput::default()
        });
        assert_eq!(
            list_wsl_distros_with_runner(
                true,
                r"C:\Windows\System32\wsl.exe",
                &[],
                &secret_runner,
                None,
            ),
            json!({
                "action": "wslDistros",
                "distros": { "state": "failed", "reason": "failed" }
            })
        );

        // Pre-cancel skips runner completely.
        let pre_cancel = AtomicBool::new(true);
        let never_runner = ScriptedRunner::new(|_, _, _| panic!("must not run when cancelled"));
        assert_eq!(
            list_wsl_distros_with_runner(
                true,
                r"C:\Windows\System32\wsl.exe",
                &[],
                &never_runner,
                Some(&pre_cancel),
            ),
            json!({
                "action": "wslDistros",
                "distros": {
                    "state": "failed",
                    "reason": "failed",
                    "detail": "WSL discovery cancelled"
                }
            })
        );

        // Mid-discovery cancel between verbose and running probes returns cancelled.
        let mid_cancel = AtomicBool::new(false);
        let mid_runner = ScriptedRunner::new(|_, args, cancel| {
            if args == PROBE_LIST_VERBOSE_ARGS {
                if let Some(flag) = cancel {
                    flag.store(true, Ordering::Release);
                }
                WslProbeOutput {
                    code: Some(0),
                    stdout: b"  NAAM  STATUS  VERSIE\n* Ubuntu  Actief  2\n".to_vec(),
                    ..WslProbeOutput::default()
                }
            } else {
                WslProbeOutput {
                    cancelled: true,
                    ..WslProbeOutput::default()
                }
            }
        });
        assert_eq!(
            list_wsl_distros_with_runner(
                true,
                r"C:\Windows\System32\wsl.exe",
                &[],
                &mid_runner,
                Some(&mid_cancel),
            ),
            json!({
                "action": "wslDistros",
                "distros": {
                    "state": "failed",
                    "reason": "failed",
                    "detail": "WSL discovery cancelled"
                }
            })
        );
    }

    #[test]
    fn std_wsl_probe_runner_rejects_untrusted_args_and_pre_cancel_without_spawning() {
        let pre_cancel = AtomicBool::new(true);
        let cancelled = StdWslProbeRunner.run_probe(
            r"C:\Windows\System32\wsl.exe",
            PROBE_LIST_VERBOSE_ARGS,
            1_000,
            1024,
            Some(&pre_cancel),
        );
        assert!(cancelled.cancelled);

        for bad_args in [
            &["--shutdown"][..],
            &["-d", "Ubuntu", "--exec", "sh"][..],
            &["--list", "--verbose", "--extra"][..],
        ] {
            let rejected = StdWslProbeRunner.run_probe(
                r"C:\Windows\System32\wsl.exe",
                bad_args,
                1_000,
                1024,
                None,
            );
            assert_eq!(rejected.code, Some(1));
            assert!(
                rejected
                    .spawn_error_message
                    .as_deref()
                    .is_some_and(|m| m.starts_with("EINVAL:"))
            );
        }

        let bad_prog = StdWslProbeRunner.run_probe("", PROBE_LIST_VERBOSE_ARGS, 1_000, 1024, None);
        assert_eq!(bad_prog.code, Some(1));
        assert!(
            bad_prog
                .spawn_error_message
                .as_deref()
                .is_some_and(|m| m.starts_with("EINVAL:"))
        );
    }
}
