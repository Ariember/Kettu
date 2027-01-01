//! Cross-platform native system trash execution for local desktop `files.delete`.
//!
//! Mirrors `native/desktop/preview/live-file-actions.ts`:
//! - Windows: trusted `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe` with hidden
//!   window, static PowerShell 5 + C# `IFileOperation` script from `trash-scripts.json`, and
//!   Base64 UTF-8 JSON paths on stdin only (never in argv).
//! - macOS: `/usr/bin/osascript` with static JXA `NSFileManager.trashItemAtURL` script from
//!   `trash-scripts.json` and UTF-8 JSON paths on stdin only.
//! - Linux: trusted `/usr/bin/gio` or `/bin/gio` with `["trash", "--", path]` per target.
//!
//! Never interpolates paths into a shell, never falls back to permanent removal, never retries on
//! failure, enforces a bounded 30-second timeout with process-tree cleanup, and drains pipes on
//! dedicated threads to prevent deadlocks.

use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde::Deserialize;
use serde_json::json;

use super::platform::validate_local_action_path;
use super::{is_bidi_control, is_windows_device_name, strip_windows_prefix, utf16_len};

pub(super) const MAX_TRASH_PATHS: usize = 256;
pub(super) const WINDOWS_TRASH_MAX_PATH_LENGTH: usize = 248;
pub(super) const DEFAULT_TRASH_TIMEOUT: Duration = Duration::from_secs(30);

const MAX_TRASH_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_COMMAND_OUTPUT_BYTES: usize = 64 * 1024;
const READ_CHUNK_BYTES: usize = 8 * 1024;
const TRASH_OK_SENTINEL: &str = "KETTU_TRASH_OK";
const ERROR_PREFIX: &str = "KETTU_ERR:";
const DARWIN_OSASCRIPT_PATH: &str = "/usr/bin/osascript";
const LINUX_GIO_CANDIDATES: &[&str] = &["/usr/bin/gio", "/bin/gio"];
const TRASH_SCRIPTS_JSON: &str = include_str!("trash-scripts.json");

#[derive(Deserialize)]
struct TrashScripts {
    #[serde(rename = "windowsTrash")]
    windows_trash: Vec<String>,
    #[serde(rename = "darwinTrash")]
    darwin_trash: Vec<String>,
}

fn load_trash_scripts() -> &'static TrashScripts {
    static SCRIPTS: OnceLock<TrashScripts> = OnceLock::new();
    SCRIPTS.get_or_init(|| {
        serde_json::from_str(TRASH_SCRIPTS_JSON)
            .expect("embedded trash-scripts.json must be valid JSON")
    })
}

pub(super) fn windows_trash_script() -> &'static str {
    static SCRIPT: OnceLock<String> = OnceLock::new();
    SCRIPT.get_or_init(|| load_trash_scripts().windows_trash.join("\n"))
}

pub(super) fn darwin_trash_script() -> &'static str {
    static SCRIPT: OnceLock<String> = OnceLock::new();
    SCRIPT.get_or_init(|| load_trash_scripts().darwin_trash.join("\n"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrashPlatform {
    Windows,
    MacOs,
    Linux,
    Unsupported,
}

impl TrashPlatform {
    pub(super) const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else {
            Self::Unsupported
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct TrashOptions {
    pub platform: TrashPlatform,
    pub system_root: Option<String>,
    pub windir: Option<String>,
    pub timeout: Duration,
}

impl TrashOptions {
    pub(super) fn current() -> Self {
        Self {
            platform: TrashPlatform::current(),
            system_root: std::env::var("SystemRoot").ok(),
            windir: std::env::var("WINDIR").ok(),
            timeout: DEFAULT_TRASH_TIMEOUT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TrashCommandRequest {
    pub command: String,
    pub args: Vec<String>,
    pub stdin: Option<Vec<u8>>,
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TrashCommandOutput {
    pub success: bool,
    pub stdout: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrashExecError {
    TimedOut,
    SpawnFailed,
    IoFailed,
}

pub(super) trait TrashExecutor {
    fn file_exists(&self, path: &str) -> bool;
    fn run(&self, request: TrashCommandRequest) -> Result<TrashCommandOutput, TrashExecError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrashOutcome {
    Done,
    NoTrash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrashError {
    InvalidPath,
    NotFound,
    TooLarge,
    TimedOut,
    Failed,
}

/// Converts an on-disk canonical path to a validated local action path.
/// Strips Windows verbatim `\\?\` drive prefixes while rejecting UNC, device, and pipe paths.
pub(super) fn canonical_to_local_action_path(path: &Path) -> Option<String> {
    let raw = path.to_str()?;
    if cfg!(windows) {
        if raw.starts_with(r"\\.\") || raw.starts_with(r"\??\") {
            return None;
        }
        let stripped = strip_windows_prefix(raw);
        if stripped.len() >= 5 && stripped.as_bytes()[..5].eq_ignore_ascii_case(b"pipe\\") {
            return None;
        }
        validate_local_action_path(&stripped)
    } else {
        validate_local_action_path(raw)
    }
}

fn validate_windows_action_path(raw: &str) -> Option<String> {
    if raw.is_empty() || utf16_len(raw) > 4_096 {
        return None;
    }
    if raw.chars().any(|c| c.is_control() || is_bidi_control(c)) {
        return None;
    }
    let bytes = raw.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !matches!(bytes[2], b'\\' | b'/')
    {
        return None;
    }
    let drive = (bytes[0] as char).to_ascii_uppercase();
    let rest = raw[3..].trim_end_matches(['\\', '/']);
    if rest.is_empty() {
        return None;
    }
    let mut segments = Vec::new();
    for seg in rest.split(['\\', '/']) {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.ends_with(' ')
            || seg.ends_with('.')
            || seg
                .chars()
                .any(|c| matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
            || is_windows_device_name(seg)
        {
            return None;
        }
        segments.push(seg);
    }
    if segments.is_empty() {
        return None;
    }
    Some(format!("{drive}:\\{}", segments.join("\\")))
}

fn validate_posix_action_path(raw: &str, linux: bool) -> Option<String> {
    if raw.is_empty() || utf16_len(raw) > 4_096 {
        return None;
    }
    if raw.chars().any(|c| c.is_control() || is_bidi_control(c)) {
        return None;
    }
    if !raw.starts_with('/') || raw.starts_with("//") {
        return None;
    }
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let mut segments = Vec::new();
    for seg in trimmed[1..].split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        segments.push(seg);
    }
    let first = *segments.first()?;
    if first == "dev" || (linux && (first == "proc" || first == "sys")) {
        return None;
    }
    Some(format!("/{}", segments.join("/")))
}

/// Validates and normalizes an absolute local path for `platform`, delegating to
/// `files/platform.rs::validate_local_action_path` when running on the matching host platform.
pub(super) fn validate_local_action_path_for(raw: &str, platform: TrashPlatform) -> Option<String> {
    if platform == TrashPlatform::Unsupported {
        return None;
    }
    if platform == TrashPlatform::current() {
        return validate_local_action_path(raw);
    }
    match platform {
        TrashPlatform::Windows => validate_windows_action_path(raw),
        TrashPlatform::MacOs => validate_posix_action_path(raw, false),
        TrashPlatform::Linux => validate_posix_action_path(raw, true),
        TrashPlatform::Unsupported => None,
    }
}

pub(super) fn resolve_windows_powershell_path(
    system_root: Option<&str>,
    windir: Option<&str>,
) -> Option<String> {
    let raw_root = system_root.or(windir).unwrap_or(r"C:\Windows");
    let valid_root = validate_local_action_path_for(raw_root, TrashPlatform::Windows)?;
    Some(format!(
        r"{valid_root}\System32\WindowsPowerShell\v1.0\powershell.exe"
    ))
}

fn parse_windows_trash_error(stdout: &str) -> Result<TrashOutcome, TrashError> {
    let trimmed = stdout.trim();
    let Some(code) = trimmed.strip_prefix(ERROR_PREFIX).map(str::trim) else {
        return Err(TrashError::Failed);
    };
    match code {
        "RECYCLE_DISABLED" | "UNSUPPORTED_VOLUME" | "NOT_RECYCLED" => Ok(TrashOutcome::NoTrash),
        "TOO_LARGE" => Err(TrashError::TooLarge),
        "NOT_FOUND" => Err(TrashError::NotFound),
        "INVALID" => Err(TrashError::InvalidPath),
        _ => Err(TrashError::Failed),
    }
}

fn normalize_timeout(timeout: Duration) -> Duration {
    if timeout.is_zero() {
        DEFAULT_TRASH_TIMEOUT
    } else {
        timeout.min(MAX_TRASH_TIMEOUT)
    }
}

/// Moves validated absolute local paths to the OS native trash / Recycle Bin using `executor`.
/// Pre-validates all paths before invoking any helper, never falls back to permanent removal,
/// never retries on failure, and stops immediately on Linux after a partial failure.
pub(super) fn trash_local_paths_with_executor<E: TrashExecutor + ?Sized>(
    raw_paths: &[String],
    options: &TrashOptions,
    executor: &E,
) -> Result<TrashOutcome, TrashError> {
    if raw_paths.is_empty() || raw_paths.len() > MAX_TRASH_PATHS {
        return Err(TrashError::InvalidPath);
    }
    if options.platform == TrashPlatform::Unsupported {
        return Ok(TrashOutcome::NoTrash);
    }

    let mut validated = Vec::with_capacity(raw_paths.len());
    let mut seen = HashSet::with_capacity(raw_paths.len());
    for raw in raw_paths {
        let checked =
            validate_local_action_path_for(raw, options.platform).ok_or(TrashError::InvalidPath)?;
        let dedupe_key = if options.platform == TrashPlatform::Windows {
            checked.to_lowercase()
        } else {
            checked.clone()
        };
        if seen.insert(dedupe_key) {
            validated.push(checked);
        }
    }
    if validated.is_empty() {
        return Err(TrashError::InvalidPath);
    }
    if options.platform == TrashPlatform::Windows
        && validated
            .iter()
            .any(|item| utf16_len(item) > WINDOWS_TRASH_MAX_PATH_LENGTH)
    {
        return Ok(TrashOutcome::NoTrash);
    }

    let timeout = normalize_timeout(options.timeout);

    match options.platform {
        TrashPlatform::Windows => {
            let Some(ps_exe) = resolve_windows_powershell_path(
                options.system_root.as_deref(),
                options.windir.as_deref(),
            ) else {
                return Ok(TrashOutcome::NoTrash);
            };
            if !executor.file_exists(&ps_exe) {
                return Ok(TrashOutcome::NoTrash);
            }
            let payload = serde_json::to_vec(&json!({ "paths": validated }))
                .map_err(|_| TrashError::Failed)?;
            let stdin = BASE64_STANDARD.encode(&payload).into_bytes();
            let request = TrashCommandRequest {
                command: ps_exe,
                args: vec![
                    "-NoProfile".to_owned(),
                    "-NonInteractive".to_owned(),
                    "-STA".to_owned(),
                    "-Command".to_owned(),
                    windows_trash_script().to_owned(),
                ],
                stdin: Some(stdin),
                timeout,
            };
            match executor.run(request) {
                Ok(out) => {
                    if out.success && out.stdout.trim() == TRASH_OK_SENTINEL {
                        Ok(TrashOutcome::Done)
                    } else {
                        parse_windows_trash_error(&out.stdout)
                    }
                }
                Err(TrashExecError::TimedOut) => Err(TrashError::TimedOut),
                Err(TrashExecError::SpawnFailed | TrashExecError::IoFailed) => {
                    Err(TrashError::Failed)
                }
            }
        }
        TrashPlatform::MacOs => {
            if !executor.file_exists(DARWIN_OSASCRIPT_PATH) {
                return Ok(TrashOutcome::NoTrash);
            }
            let stdin = serde_json::to_vec(&json!({ "paths": validated }))
                .map_err(|_| TrashError::Failed)?;
            let request = TrashCommandRequest {
                command: DARWIN_OSASCRIPT_PATH.to_owned(),
                args: vec![
                    "-l".to_owned(),
                    "JavaScript".to_owned(),
                    "-e".to_owned(),
                    darwin_trash_script().to_owned(),
                ],
                stdin: Some(stdin),
                timeout,
            };
            match executor.run(request) {
                Ok(out) if out.success && out.stdout.trim() == TRASH_OK_SENTINEL => {
                    Ok(TrashOutcome::Done)
                }
                Ok(_) => Err(TrashError::Failed),
                Err(TrashExecError::TimedOut) => Err(TrashError::TimedOut),
                Err(TrashExecError::SpawnFailed | TrashExecError::IoFailed) => {
                    Err(TrashError::Failed)
                }
            }
        }
        TrashPlatform::Linux => {
            let Some(&gio_path) = LINUX_GIO_CANDIDATES
                .iter()
                .find(|candidate| executor.file_exists(candidate))
            else {
                return Ok(TrashOutcome::NoTrash);
            };
            let deadline = Instant::now() + timeout;
            let mut completed = 0usize;
            for target in validated {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(TrashError::TimedOut);
                }
                let request = TrashCommandRequest {
                    command: gio_path.to_owned(),
                    args: vec!["trash".to_owned(), "--".to_owned(), target],
                    stdin: None,
                    timeout: remaining,
                };
                match executor.run(request) {
                    Ok(out) if out.success => {
                        completed += 1;
                    }
                    Ok(_) | Err(TrashExecError::SpawnFailed | TrashExecError::IoFailed) => {
                        // Once any item has been trashed, surface a failure immediately without
                        // retrying or offering `no-trash` escalation for the whole batch.
                        if completed == 0 {
                            return Ok(TrashOutcome::NoTrash);
                        }
                        return Err(TrashError::Failed);
                    }
                    Err(TrashExecError::TimedOut) => return Err(TrashError::TimedOut),
                }
            }
            Ok(TrashOutcome::Done)
        }
        TrashPlatform::Unsupported => Ok(TrashOutcome::NoTrash),
    }
}

// ---------------------------------------------------------------------------
// Real OS bounded process executor (hidden Windows window, job/pgroup cleanup)
// ---------------------------------------------------------------------------

pub(super) struct SystemTrashExecutor;

impl SystemTrashExecutor {
    pub(super) const fn current() -> Self {
        Self
    }
}

enum ReadOutcome {
    Done(Vec<u8>),
    TooLarge,
    IoError,
}

fn read_bounded_stream<R: Read>(mut reader: R, max_bytes: usize) -> ReadOutcome {
    let mut out = Vec::new();
    let mut chunk = [0u8; READ_CHUNK_BYTES];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return ReadOutcome::Done(out),
            Ok(n) => {
                if out.len().saturating_add(n) > max_bytes {
                    return ReadOutcome::TooLarge;
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return ReadOutcome::IoError,
        }
    }
}

fn spawn_stdout_reader(
    pipe: impl Read + Send + 'static,
    limit: usize,
) -> Result<Receiver<ReadOutcome>, TrashExecError> {
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("kettu-trash-stdout".to_owned())
        .spawn(move || {
            let _ = tx.send(read_bounded_stream(pipe, limit));
        })
        .map_err(|_| TrashExecError::IoFailed)?;
    Ok(rx)
}

struct TrashChildGuard {
    child: Child,
    #[cfg(windows)]
    job: Option<crate::pty::windows_job::WindowsJobGroup>,
    cached_status: Option<ExitStatus>,
    reaped: bool,
}

impl TrashChildGuard {
    fn spawn(cmd: &mut Command) -> Result<Self, TrashExecError> {
        #[allow(unused_mut)]
        let mut child = cmd.spawn().map_err(|_| TrashExecError::SpawnFailed)?;
        #[allow(unused_mut)]
        let (mut cached_status, mut reaped) = (None, false);

        #[cfg(windows)]
        let job = {
            use std::os::windows::io::AsRawHandle;
            let job = match crate::pty::windows_job::WindowsJobGroup::create() {
                Ok(job) => job,
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(TrashExecError::SpawnFailed);
                }
            };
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
                        return Err(TrashExecError::SpawnFailed);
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

    fn wait_until(&mut self, deadline: Instant) -> Option<ExitStatus> {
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

    fn terminate_and_reap(&mut self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
        #[cfg(unix)]
        {
            let pid = self.child.id();
            if let Ok(pgid) = i32::try_from(pid)
                && pgid > 0
            {
                // SAFETY: The child was placed in its own process group (`pgid == pid`) in pre_exec.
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

impl Drop for TrashChildGuard {
    fn drop(&mut self) {
        if !self.reaped {
            self.terminate_and_reap();
        }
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

impl TrashExecutor for SystemTrashExecutor {
    fn file_exists(&self, path: &str) -> bool {
        let Ok(meta) = fs::metadata(path) else {
            return false;
        };
        if !meta.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if (meta.permissions().mode() & 0o111) == 0 {
                return false;
            }
        }
        true
    }

    fn run(&self, request: TrashCommandRequest) -> Result<TrashCommandOutput, TrashExecError> {
        let deadline = Instant::now() + normalize_timeout(request.timeout);

        let mut cmd = Command::new(&request.command);
        if let Some(parent) = Path::new(&request.command).parent()
            && fs::metadata(parent).is_ok_and(|meta| meta.is_dir())
        {
            cmd.current_dir(parent);
        }
        cmd.args(&request.args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(if request.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }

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

        let mut guard = TrashChildGuard::spawn(&mut cmd)?;
        let stdout_rx = spawn_stdout_reader(
            guard.child.stdout.take().ok_or(TrashExecError::IoFailed)?,
            MAX_COMMAND_OUTPUT_BYTES,
        )?;

        if let Some(input) = request.stdin {
            let mut pipe = guard.child.stdin.take().ok_or(TrashExecError::IoFailed)?;
            thread::Builder::new()
                .name("kettu-trash-stdin".to_owned())
                .spawn(move || {
                    let _ = pipe.write_all(&input);
                })
                .map_err(|_| TrashExecError::IoFailed)?;
        }

        let Some(status) = guard.wait_until(deadline) else {
            guard.terminate_and_reap();
            return Err(TrashExecError::TimedOut);
        };

        let remaining = deadline.saturating_duration_since(Instant::now());
        let outcome = match stdout_rx.recv_timeout(remaining) {
            Ok(outcome) => outcome,
            Err(_) => {
                guard.terminate_and_reap();
                return Err(TrashExecError::TimedOut);
            }
        };

        let bytes = match outcome {
            ReadOutcome::Done(bytes) => bytes,
            ReadOutcome::TooLarge | ReadOutcome::IoError => return Err(TrashExecError::IoFailed),
        };
        let stdout = String::from_utf8(bytes).map_err(|_| TrashExecError::IoFailed)?;
        Ok(TrashCommandOutput {
            success: status.success(),
            stdout,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const SECRET_CANARY: &str = "secret-trash-canary-9182";

    struct FakeExecutor {
        existing: HashSet<String>,
        responses: RefCell<Vec<Result<TrashCommandOutput, TrashExecError>>>,
        seen: RefCell<Vec<TrashCommandRequest>>,
    }

    impl FakeExecutor {
        fn new(
            existing: &[&str],
            responses: Vec<Result<TrashCommandOutput, TrashExecError>>,
        ) -> Self {
            Self {
                existing: existing.iter().map(|s| (*s).to_owned()).collect(),
                responses: RefCell::new(responses),
                seen: RefCell::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<TrashCommandRequest> {
            self.seen.borrow().clone()
        }
    }

    impl TrashExecutor for FakeExecutor {
        fn file_exists(&self, path: &str) -> bool {
            self.existing.contains(path)
        }

        fn run(&self, request: TrashCommandRequest) -> Result<TrashCommandOutput, TrashExecError> {
            self.seen.borrow_mut().push(request);
            let mut queue = self.responses.borrow_mut();
            if queue.is_empty() {
                panic!("unexpected extra command invocation");
            }
            queue.remove(0)
        }
    }

    fn decode_win_stdin(stdin: &Option<Vec<u8>>) -> serde_json::Value {
        let raw = stdin.as_ref().expect("windows trash must send stdin");
        let decoded = BASE64_STANDARD
            .decode(raw)
            .expect("windows trash stdin must be base64");
        serde_json::from_slice(&decoded).expect("decoded stdin must be json")
    }

    #[test]
    fn embedded_scripts_contain_required_guards_and_sentinels() {
        let win = windows_trash_script();
        assert!(win.contains("FOFX_RECYCLEONDELETE"));
        assert!(win.contains("TSF_DELETE_RECYCLE_IF_POSSIBLE"));
        assert!(win.contains("PreDeleteItem"));
        assert!(win.contains("PostDeleteItem"));
        assert!(win.contains("psiNewlyCreated"));
        assert!(win.contains("NukeOnDelete"));
        assert!(win.contains("NoRecycleFiles"));
        assert!(win.contains("DRIVE_FIXED"));
        assert!(win.contains("SHQueryRecycleBin64"));
        assert!(win.contains("KETTU_TRASH_OK"));

        let mac = darwin_trash_script();
        assert!(mac.contains("trashItemAtURLResultingItemURLError"));
        assert!(mac.contains("KETTU_TRASH_OK"));
    }

    #[test]
    fn windows_trash_uses_stdin_only_and_maps_all_error_codes() {
        let ps = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe";
        let secret_path = format!(r"C:\Users\Alice\{SECRET_CANARY}\测试 'file',1.txt");
        let opts = TrashOptions {
            platform: TrashPlatform::Windows,
            system_root: Some(r"C:\Windows".to_owned()),
            windir: None,
            timeout: DEFAULT_TRASH_TIMEOUT,
        };

        let exec = FakeExecutor::new(
            &[ps],
            vec![Ok(TrashCommandOutput {
                success: true,
                stdout: "KETTU_TRASH_OK\r\n".to_owned(),
            })],
        );
        let outcome = trash_local_paths_with_executor(
            &[
                secret_path.clone(),
                secret_path.to_lowercase(),
                "C:/Users/Alice/dir/".to_owned(),
            ],
            &opts,
            &exec,
        )
        .unwrap();
        assert_eq!(outcome, TrashOutcome::Done);

        let calls = exec.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].command, ps);
        assert_eq!(
            &calls[0].args[..4],
            &["-NoProfile", "-NonInteractive", "-STA", "-Command"]
        );
        assert_eq!(calls[0].args[4], windows_trash_script());
        for arg in &calls[0].args {
            assert!(!arg.contains(SECRET_CANARY), "path leaked into argv");
            assert!(!arg.contains("测试"), "path leaked into argv");
        }
        assert_eq!(
            decode_win_stdin(&calls[0].stdin),
            json!({ "paths": [secret_path, r"C:\Users\Alice\dir"] })
        );

        // Non-sentinel stdout must never pretend success.
        let empty = FakeExecutor::new(
            &[ps],
            vec![Ok(TrashCommandOutput {
                success: true,
                stdout: String::new(),
            })],
        );
        assert_eq!(
            trash_local_paths_with_executor(&[r"C:\work\a.txt".to_owned()], &opts, &empty),
            Err(TrashError::Failed)
        );

        // Mapped Recycle Bin sentinel error codes (on non-zero exit).
        for (code, expected) in [
            ("RECYCLE_DISABLED", Ok(TrashOutcome::NoTrash)),
            ("UNSUPPORTED_VOLUME", Ok(TrashOutcome::NoTrash)),
            ("NOT_RECYCLED", Ok(TrashOutcome::NoTrash)),
            ("TOO_LARGE", Err(TrashError::TooLarge)),
            ("NOT_FOUND", Err(TrashError::NotFound)),
            ("INVALID", Err(TrashError::InvalidPath)),
            ("FAILED", Err(TrashError::Failed)),
        ] {
            let err_exec = FakeExecutor::new(
                &[ps],
                vec![Ok(TrashCommandOutput {
                    success: false,
                    stdout: format!("KETTU_ERR:{code}\r\n"),
                })],
            );
            let res =
                trash_local_paths_with_executor(&[r"C:\work\a.txt".to_owned()], &opts, &err_exec);
            assert_eq!(res, expected, "code={code}");
            assert_eq!(err_exec.calls().len(), 1, "must not retry on {code}");
        }

        // Timeout never retries or falls back.
        let timeout_exec = FakeExecutor::new(&[ps], vec![Err(TrashExecError::TimedOut)]);
        assert_eq!(
            trash_local_paths_with_executor(&[r"C:\work\a.txt".to_owned()], &opts, &timeout_exec),
            Err(TrashError::TimedOut)
        );
        assert_eq!(timeout_exec.calls().len(), 1);

        // Missing powershell.exe -> NoTrash without invoking executor.
        let missing_ps = FakeExecutor::new(&[], vec![]);
        assert_eq!(
            trash_local_paths_with_executor(&[r"C:\work\a.txt".to_owned()], &opts, &missing_ps),
            Ok(TrashOutcome::NoTrash)
        );
        assert!(missing_ps.calls().is_empty());

        // Path exceeding 248 UTF-16 units -> NoTrash without invoking executor.
        let long_path = format!(r"C:\work\{}.txt", "a".repeat(WINDOWS_TRASH_MAX_PATH_LENGTH));
        let long_exec = FakeExecutor::new(&[ps], vec![]);
        assert_eq!(
            trash_local_paths_with_executor(&[long_path], &opts, &long_exec),
            Ok(TrashOutcome::NoTrash)
        );
        assert!(long_exec.calls().is_empty());

        // Invalid path alongside long path still rejects as InvalidPath.
        let mixed_bad = FakeExecutor::new(&[ps], vec![]);
        assert_eq!(
            trash_local_paths_with_executor(
                &[
                    format!(r"C:\work\{}.txt", "a".repeat(WINDOWS_TRASH_MAX_PATH_LENGTH)),
                    r"\\server\share\x.txt".to_owned(),
                ],
                &opts,
                &mixed_bad,
            ),
            Err(TrashError::InvalidPath)
        );
        assert!(mixed_bad.calls().is_empty());
    }

    #[test]
    fn macos_trash_uses_osascript_stdin_only_and_rejects_bad_output() {
        let opts = TrashOptions {
            platform: TrashPlatform::MacOs,
            system_root: None,
            windir: None,
            timeout: DEFAULT_TRASH_TIMEOUT,
        };
        let target = format!("/Users/alice/{SECRET_CANARY}/note.txt");
        let exec = FakeExecutor::new(
            &[DARWIN_OSASCRIPT_PATH],
            vec![Ok(TrashCommandOutput {
                success: true,
                stdout: "KETTU_TRASH_OK\n".to_owned(),
            })],
        );
        assert_eq!(
            trash_local_paths_with_executor(std::slice::from_ref(&target), &opts, &exec),
            Ok(TrashOutcome::Done)
        );
        let calls = exec.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].command, DARWIN_OSASCRIPT_PATH);
        assert_eq!(
            calls[0].args,
            vec!["-l", "JavaScript", "-e", darwin_trash_script()]
        );
        for arg in &calls[0].args {
            assert!(!arg.contains(SECRET_CANARY));
        }
        let stdin_json: serde_json::Value =
            serde_json::from_slice(calls[0].stdin.as_ref().unwrap()).unwrap();
        assert_eq!(stdin_json, json!({ "paths": [target] }));

        // Missing osascript -> NoTrash.
        let missing = FakeExecutor::new(&[], vec![]);
        assert_eq!(
            trash_local_paths_with_executor(&["/Users/alice/a.txt".to_owned()], &opts, &missing),
            Ok(TrashOutcome::NoTrash)
        );
        assert!(missing.calls().is_empty());

        // Non-sentinel output -> Failed.
        let bad_out = FakeExecutor::new(
            &[DARWIN_OSASCRIPT_PATH],
            vec![Ok(TrashCommandOutput {
                success: true,
                stdout: "ok".to_owned(),
            })],
        );
        assert_eq!(
            trash_local_paths_with_executor(&["/Users/alice/a.txt".to_owned()], &opts, &bad_out),
            Err(TrashError::Failed)
        );
    }

    #[test]
    fn linux_trash_uses_safe_gio_and_stops_on_partial_failure_without_retry() {
        let opts = TrashOptions {
            platform: TrashPlatform::Linux,
            system_root: None,
            windir: None,
            timeout: DEFAULT_TRASH_TIMEOUT,
        };

        // Missing both /usr/bin/gio and /bin/gio -> NoTrash.
        let missing = FakeExecutor::new(&[], vec![]);
        assert_eq!(
            trash_local_paths_with_executor(&["/home/alice/a.txt".to_owned()], &opts, &missing),
            Ok(TrashOutcome::NoTrash)
        );
        assert!(missing.calls().is_empty());

        // Falls back to /bin/gio and uses `--` option terminator.
        let ok_exec = FakeExecutor::new(
            &["/bin/gio"],
            vec![
                Ok(TrashCommandOutput {
                    success: true,
                    stdout: String::new(),
                }),
                Ok(TrashCommandOutput {
                    success: true,
                    stdout: String::new(),
                }),
            ],
        );
        assert_eq!(
            trash_local_paths_with_executor(
                &[
                    "/home/alice/-leading-dash.txt".to_owned(),
                    "/home/alice/b.txt".to_owned(),
                ],
                &opts,
                &ok_exec,
            ),
            Ok(TrashOutcome::Done)
        );
        let calls = ok_exec.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].command, "/bin/gio");
        assert_eq!(
            calls[0].args,
            vec!["trash", "--", "/home/alice/-leading-dash.txt"]
        );
        assert!(calls[0].stdin.is_none());

        // Failure on first target (0 completed) -> NoTrash without continuing.
        let first_fail = FakeExecutor::new(
            &["/usr/bin/gio"],
            vec![Ok(TrashCommandOutput {
                success: false,
                stdout: String::new(),
            })],
        );
        assert_eq!(
            trash_local_paths_with_executor(
                &[
                    "/home/alice/a.txt".to_owned(),
                    "/home/alice/b.txt".to_owned(),
                ],
                &opts,
                &first_fail,
            ),
            Ok(TrashOutcome::NoTrash)
        );
        assert_eq!(first_fail.calls().len(), 1);

        // Failure AFTER first target succeeded -> Failed (NOT NoTrash), stops immediately without
        // retrying target 1 or attempting target 3.
        let partial_fail = FakeExecutor::new(
            &["/usr/bin/gio"],
            vec![
                Ok(TrashCommandOutput {
                    success: true,
                    stdout: String::new(),
                }),
                Ok(TrashCommandOutput {
                    success: false,
                    stdout: String::new(),
                }),
            ],
        );
        assert_eq!(
            trash_local_paths_with_executor(
                &[
                    "/home/alice/a.txt".to_owned(),
                    "/home/alice/b.txt".to_owned(),
                    "/home/alice/c.txt".to_owned(),
                ],
                &opts,
                &partial_fail,
            ),
            Err(TrashError::Failed)
        );
        let partial_calls = partial_fail.calls();
        assert_eq!(partial_calls.len(), 2);
        assert_eq!(partial_calls[0].args[2], "/home/alice/a.txt");
        assert_eq!(partial_calls[1].args[2], "/home/alice/b.txt");

        // Rejects /proc, /sys, /dev before invoking gio.
        let bad_linux = FakeExecutor::new(&["/usr/bin/gio"], vec![]);
        for forbidden in ["/proc/self/environ", "/sys/kernel/notes", "/dev/null", "/"] {
            assert_eq!(
                trash_local_paths_with_executor(&[forbidden.to_owned()], &opts, &bad_linux),
                Err(TrashError::InvalidPath),
                "expected reject for {forbidden}"
            );
        }
        assert!(bad_linux.calls().is_empty());
    }

    #[test]
    fn rejects_empty_oversized_and_unsupported_platform() {
        let opts = TrashOptions {
            platform: TrashPlatform::Windows,
            system_root: Some(r"C:\Windows".to_owned()),
            windir: None,
            timeout: DEFAULT_TRASH_TIMEOUT,
        };
        let exec = FakeExecutor::new(&[], vec![]);
        assert_eq!(
            trash_local_paths_with_executor(&[], &opts, &exec),
            Err(TrashError::InvalidPath)
        );
        let too_many: Vec<String> = (0..=MAX_TRASH_PATHS)
            .map(|i| format!(r"C:\work\f{i}.txt"))
            .collect();
        assert_eq!(
            trash_local_paths_with_executor(&too_many, &opts, &exec),
            Err(TrashError::InvalidPath)
        );

        let unsupported = TrashOptions {
            platform: TrashPlatform::Unsupported,
            system_root: None,
            windir: None,
            timeout: DEFAULT_TRASH_TIMEOUT,
        };
        assert_eq!(
            trash_local_paths_with_executor(&["/tmp/a.txt".to_owned()], &unsupported, &exec),
            Ok(TrashOutcome::NoTrash)
        );
        assert!(exec.calls().is_empty());
    }
}
