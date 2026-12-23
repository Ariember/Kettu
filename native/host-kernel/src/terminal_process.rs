//! Native OS process snapshots, foreground command inspection, POSIX TTY mode
//! probing, and safe Windows process-tree termination for terminal-host and
//! agent-host.
//!
//! All OS probes and termination waits run on Tokio's blocking thread pool so
//! the Node.js event loop and libuv's default worker pool are never blocked.

use napi::bindgen_prelude::{Env, Error, PromiseRaw, Result};
use napi_derive::napi;

mod busy;
mod unix_group;

pub use busy::{NativeUnixBusyTerminalInput, NativeUnixBusyTerminalResult, NativeWindowsProcess};
pub use unix_group::{
    NativeSignalFailure, NativeStopCommandResult, NativeUnixKillGroupRequest,
    NativeUnixKillGroupResult, UnixProcessGroupKillCancel, create_unix_process_group_kill,
    signal_unix_tree, stop_unix_command,
};

#[cfg(any(unix, test))]
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(dead_code)]
pub(super) struct UnixProcessIdentity {
    pub started_at_ms: f64,
    pub pgid: u32,
    pub dead: bool,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const MAX_PROCESS_ENTRIES: usize = 65_536;

#[cfg(any(windows, test))]
const FILETIME_EPOCH_MS: u64 = 11_644_473_600_000;

/// Tolerance used ONLY when an upper-layer caller provides an approximate JS
/// `Date.now()` `startedAtMs` without exact 100ns `creationTicks`.
#[cfg(any(windows, test))]
const UPPER_LAYER_START_SLACK_MS: u64 = 2_000;

#[cfg(target_os = "linux")]
const MAX_PROC_STAT_BYTES: usize = 64 * 1024;

#[cfg(target_os = "linux")]
const MAX_PROC_CMDLINE_BYTES: usize = 256 * 1024;

#[cfg(target_os = "macos")]
const MAX_MACOS_PROCARGS_BYTES: usize = 256 * 1024;

#[cfg(any(target_os = "macos", test))]
const MAX_MACOS_ARGC: usize = 8_192;

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeProcessRow {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    pub started_at: f64,
    pub command: Option<String>,
    /// Exact 100ns Win32 FILETIME creation ticks (decimal u64 string on Windows; null on Unix).
    pub creation_ticks: Option<String>,
}

#[napi(object)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeWindowsProcessExpectation {
    pub pid: f64,
    /// Exact 100ns Win32 FILETIME creation ticks from `list_process_tree_rows`, if available.
    pub creation_ticks: Option<String>,
    /// Approximate creation time in Unix epoch milliseconds (e.g. `ProcessId.startedAt`).
    pub started_at_ms: Option<f64>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeKillTreeResult {
    pub terminated: u32,
    pub timed_out: bool,
    pub failed_pids: Vec<u32>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeTtyModes {
    pub echo: bool,
    pub icanon: bool,
}

async fn run_blocking<T, F>(op: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(op)
        .await
        .map_err(|_| Error::from_reason("Process inspection worker failed"))?
}

/// Returns the subset of Windows `shell_pids` that have at least one non-console-helper
/// descendant process, traversing ToolHelp32 snapshots entirely inside Rust.
#[napi]
pub fn find_busy_windows_shells<'env>(
    env: &'env Env,
    shell_pids: Vec<f64>,
) -> Result<PromiseRaw<'env, Vec<u32>>> {
    let parsed_pids = parse_pid_list(&shell_pids)?;
    env.spawn_future(run_blocking(move || {
        find_busy_windows_shells_sync(parsed_pids)
    }))
}

/// Lists lightweight Windows process entries (`pid`, `parentPid`, `name`) from
/// a single ToolHelp32 snapshot without spawning PowerShell or calling
/// `OpenProcess` per entry.
#[napi]
pub fn list_windows_processes<'env>(
    env: &'env Env,
) -> Result<PromiseRaw<'env, Vec<NativeWindowsProcess>>> {
    env.spawn_future(run_blocking(list_windows_processes_sync))
}

/// Evaluates live Unix terminals in Rust, excluding caller process groups and
/// resolving command lines only for top-level background root processes.
#[napi]
pub fn collect_unix_busy_terminals<'env>(
    env: &'env Env,
    terminals: Vec<NativeUnixBusyTerminalInput>,
    exclude_pids: Option<Vec<f64>>,
) -> Result<PromiseRaw<'env, Vec<NativeUnixBusyTerminalResult>>> {
    let mut parsed_terminals = Vec::with_capacity(terminals.len());
    for terminal in terminals {
        parsed_terminals.push(busy::ValidatedUnixTerminalInput {
            shell_pid: parse_pid_f64(terminal.shell_pid)?,
            busy: terminal.busy,
        });
    }
    let parsed_excludes = match exclude_pids {
        Some(raw) => parse_pid_list(&raw)?,
        None => Vec::new(),
    };
    env.spawn_future(run_blocking(move || {
        collect_unix_busy_terminals_sync(parsed_terminals, parsed_excludes)
    }))
}

/// Lists system process rows (`pid`, `ppid`, `pgid`, `startedAt`, optional `command`)
/// across Windows, macOS, and Linux.
#[napi]
pub fn list_process_tree_rows<'env>(
    env: &'env Env,
    include_command: bool,
) -> Result<PromiseRaw<'env, Vec<NativeProcessRow>>> {
    env.spawn_future(run_blocking(move || {
        list_process_tree_rows_sync(include_command)
    }))
}

/// Terminates one or more Windows root PIDs and their verified descendants
/// without spawning `taskkill.exe`. Accepts `Vec<f64>` and validates every PID
/// in `1..=u32::MAX` before converting so N-API never wraps oversized integers.
/// When `expected` is supplied, also verifies the live snapshot against the
/// caller's previously observed creation timestamp to close upper-layer PID reuse.
#[napi]
pub fn kill_windows_process_tree<'env>(
    env: &'env Env,
    pids: Vec<f64>,
    timeout_ms: u32,
    expected: Option<Vec<NativeWindowsProcessExpectation>>,
) -> Result<PromiseRaw<'env, NativeKillTreeResult>> {
    let parsed_pids = parse_pid_list(&pids)?;
    let parsed_expected = parse_windows_expectations(expected.as_deref())?;
    env.spawn_future(run_blocking(move || {
        kill_windows_process_tree_sync(parsed_pids, timeout_ms, parsed_expected)
    }))
}

/// Reads the foreground process group leader's argv for a Unix terminal shell PID.
/// Returns `null` on Windows or when the process cannot be inspected.
#[napi]
pub fn read_foreground_command_line<'env>(
    env: &'env Env,
    shell_pid: f64,
) -> Result<PromiseRaw<'env, Option<Vec<String>>>> {
    let pid = parse_pid_f64(shell_pid)?;
    env.spawn_future(run_blocking(move || {
        Ok(read_foreground_command_line_sync(pid))
    }))
}

/// Reads POSIX `ECHO` and `ICANON` flags from a `/dev/...` PTY device using `tcgetattr`.
/// Returns `null` on Windows or when the device cannot be inspected.
#[napi]
pub fn read_tty_modes<'env>(
    env: &'env Env,
    device: String,
) -> Result<PromiseRaw<'env, Option<NativeTtyModes>>> {
    env.spawn_future(run_blocking(move || Ok(read_tty_modes_sync(&device))))
}

// ---------------------------------------------------------------------------
// Shared pure parsing & safety helpers (compiled and unit-tested on all OSes)
// ---------------------------------------------------------------------------

fn parse_pid_f64(raw: f64) -> Result<u32> {
    if !raw.is_finite() || raw.fract() != 0.0 || raw < 1.0 || raw > f64::from(u32::MAX) {
        return Err(Error::from_reason("Invalid process ID"));
    }
    Ok(raw as u32)
}

fn parse_pid_list(raw_pids: &[f64]) -> Result<Vec<u32>> {
    let mut out = Vec::with_capacity(raw_pids.len());
    for &raw in raw_pids {
        out.push(parse_pid_f64(raw)?);
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectedProcessIdentity {
    ExactTicks(u64),
    StartedAtMs(u64),
}

fn parse_windows_expectations(
    raw: Option<&[NativeWindowsProcessExpectation]>,
) -> Result<std::collections::HashMap<u32, ExpectedProcessIdentity>> {
    let mut out = std::collections::HashMap::new();
    let Some(items) = raw else {
        return Ok(out);
    };
    for item in items {
        let pid = parse_pid_f64(item.pid)?;
        if let Some(raw_ticks) = item.creation_ticks.as_deref() {
            let ticks: u64 = raw_ticks
                .trim()
                .parse()
                .map_err(|_| Error::from_reason("Invalid process creation timestamp"))?;
            if ticks == 0 {
                return Err(Error::from_reason("Invalid process creation timestamp"));
            }
            out.insert(pid, ExpectedProcessIdentity::ExactTicks(ticks));
            continue;
        }
        if let Some(ms) = item.started_at_ms {
            if !ms.is_finite() || ms < 0.0 || ms > (u64::MAX as f64) {
                return Err(Error::from_reason("Invalid process start timestamp"));
            }
            let rounded = ms.round() as u64;
            if rounded > 0 {
                out.insert(pid, ExpectedProcessIdentity::StartedAtMs(rounded));
            }
        }
    }
    Ok(out)
}

#[cfg(any(windows, test))]
fn matches_expected_identity(actual_ticks: u64, expected: ExpectedProcessIdentity) -> bool {
    if actual_ticks == 0 {
        return false;
    }
    match expected {
        ExpectedProcessIdentity::ExactTicks(expected_ticks) => actual_ticks == expected_ticks,
        ExpectedProcessIdentity::StartedAtMs(expected_ms) => {
            let actual_ms = filetime_ticks_to_epoch_ms(actual_ticks);
            actual_ms > 0 && actual_ms.abs_diff(expected_ms) <= UPPER_LAYER_START_SLACK_MS
        }
    }
}

#[cfg(any(unix, test))]
fn is_dead_unix_state(state: &str) -> bool {
    matches!(
        state.trim().as_bytes().first().map(u8::to_ascii_uppercase),
        Some(b'Z' | b'X')
    )
}

#[cfg(any(unix, test))]
fn is_valid_tty_device(device: &str) -> bool {
    if !device.starts_with("/dev/") || device.len() <= 5 || device.contains('\0') {
        return false;
    }
    !device
        .split('/')
        .any(|segment| segment == ".." || segment == ".")
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct LinuxProcStat {
    pid: u32,
    comm: String,
    state: String,
    ppid: u32,
    pgrp: u32,
    tpgid: Option<u32>,
    start_ticks: Option<u64>,
}

#[cfg(any(target_os = "linux", test))]
fn parse_linux_proc_stat(text: &str, expected_pid: Option<u32>) -> Option<LinuxProcStat> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    if open == 0 || close <= open {
        return None;
    }
    let pid: u32 = text[..open].trim().parse().ok()?;
    if pid == 0 {
        return None;
    }
    if let Some(expected) = expected_pid
        && pid != expected
    {
        return None;
    }
    let comm = text[open + 1..close].to_string();
    let after = text.get(close + 1..)?.trim_start();
    let mut fields = after.split_ascii_whitespace();
    let state = fields.next()?.to_string();
    let ppid: u32 = fields.next()?.parse().ok()?;
    let pgrp: u32 = fields.next()?.parse().ok()?;
    let _session = fields.next()?;
    let _tty_nr = fields.next()?;
    let raw_tpgid: i64 = fields.next()?.parse().ok()?;
    let tpgid = u32::try_from(raw_tpgid).ok().filter(|&v| v > 0);
    // Field 22 in proc(5) (`starttime`) is index 19 after `) `; we already consumed 6 fields.
    let start_ticks = fields.nth(13).and_then(|raw| raw.parse::<u64>().ok());
    Some(LinuxProcStat {
        pid,
        comm,
        state,
        ppid,
        pgrp,
        tpgid,
        start_ticks,
    })
}

#[cfg(any(target_os = "linux", test))]
fn parse_linux_cmdline_bytes(bytes: &[u8], fallback_comm: &str) -> Vec<String> {
    let mut argv: Vec<String> = bytes
        .split(|&b| b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect();
    if argv.is_empty() && !fallback_comm.is_empty() {
        argv.push(fallback_comm.to_string());
    }
    argv
}

#[cfg(any(target_os = "linux", test))]
fn parse_linux_btime(proc_stat_text: &str) -> Option<u64> {
    for line in proc_stat_text.lines() {
        if let Some(rest) = line.strip_prefix("btime ") {
            return rest.trim().parse::<u64>().ok();
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
fn linux_start_time_ms(btime_secs: u64, start_ticks: u64, clk_tck: u64) -> f64 {
    if btime_secs == 0 || clk_tck == 0 {
        return 0.0;
    }
    let boot_ms = u128::from(btime_secs).saturating_mul(1_000);
    let offset_ms = u128::from(start_ticks).saturating_mul(1_000) / u128::from(clk_tck);
    boot_ms.saturating_add(offset_ms) as f64
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_procargs2(bytes: &[u8]) -> Option<Vec<String>> {
    if bytes.len() < 4 {
        return None;
    }
    let argc = i32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if argc <= 0 {
        return None;
    }
    let argc = (argc as usize).min(MAX_MACOS_ARGC);

    // Skip `exec_path` C string starting immediately after `argc`.
    let mut pos = 4;
    let exec_nul = bytes[pos..].iter().position(|&b| b == 0)?;
    pos += exec_nul + 1;

    // Skip alignment NUL padding bytes between `exec_path` and `argv[0]`.
    while pos < bytes.len() && bytes[pos] == 0 {
        pos += 1;
    }

    // Read strictly `argc` NUL-terminated entries; never read into `envp`.
    let mut argv = Vec::with_capacity(argc.min(64));
    let mut read_count = 0;
    while read_count < argc && pos < bytes.len() {
        let end = bytes[pos..]
            .iter()
            .position(|&b| b == 0)
            .map(|rel| pos + rel)
            .unwrap_or(bytes.len());
        if end > pos {
            argv.push(String::from_utf8_lossy(&bytes[pos..end]).into_owned());
        }
        read_count += 1;
        pos = if end < bytes.len() {
            end + 1
        } else {
            bytes.len()
        };
    }

    (!argv.is_empty()).then_some(argv)
}

#[cfg(any(target_os = "macos", test))]
fn macos_status_label(status: u32) -> &'static str {
    match status {
        1 => "I", // SIDL
        2 => "R", // SRUN
        3 => "S", // SSLEEP
        4 => "T", // SSTOP
        5 => "Z", // SZOMB
        _ => "?",
    }
}

#[cfg(any(target_os = "macos", test))]
fn comm_from_argv_or_fallback(argv: &[String], fallback: &str) -> String {
    if let Some(first) = argv.first() {
        let base = first.rsplit('/').next().unwrap_or(first);
        let stripped = base.strip_prefix('-').unwrap_or(base);
        if !stripped.is_empty() {
            return stripped.to_string();
        }
    }
    fallback.to_string()
}

#[cfg(any(windows, test))]
fn filetime_ticks_to_epoch_ms(ticks: u64) -> u64 {
    if ticks == 0 {
        return 0;
    }
    let ms = ticks.saturating_add(5_000) / 10_000;
    ms.saturating_sub(FILETIME_EPOCH_MS)
}

#[cfg(any(windows, test))]
fn normalize_windows_command_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_ws = false;
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t') {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out.trim().to_string()
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct WindowsSnapshotEntry {
    pid: u32,
    parent_pid: u32,
    /// Exact raw FILETIME ticks (100ns intervals since 1601-01-01 UTC) from `GetProcessTimes`,
    /// or `0` when the process creation time could not be queried.
    creation_ticks: u64,
}

#[cfg(any(windows, test))]
fn build_protected_pids(
    entries: &[WindowsSnapshotEntry],
    self_pid: u32,
) -> std::collections::HashSet<u32> {
    use std::collections::{HashMap, HashSet};

    let mut protected = HashSet::new();
    protected.insert(0);
    protected.insert(4); // Windows System process.
    if self_pid > 0 {
        protected.insert(self_pid);
    }
    let by_pid: HashMap<u32, &WindowsSnapshotEntry> =
        entries.iter().map(|entry| (entry.pid, entry)).collect();
    let mut cursor = self_pid;
    for _ in 0..256 {
        let Some(entry) = by_pid.get(&cursor) else {
            break;
        };
        let parent_pid = entry.parent_pid;
        if parent_pid == 0 || parent_pid == cursor || !protected.insert(parent_pid) {
            break;
        }
        if let Some(parent) = by_pid.get(&parent_pid)
            && entry.creation_ticks > 0
            && parent.creation_ticks > 0
            && parent.creation_ticks > entry.creation_ticks
        {
            // Parent PID was reused after `entry` started; stop walking ancestors.
            protected.remove(&parent_pid);
            break;
        }
        cursor = parent_pid;
    }
    protected
}

#[cfg(any(windows, test))]
fn collect_windows_kill_targets(
    entries: &[WindowsSnapshotEntry],
    requested_roots: &[u32],
    protected: &std::collections::HashSet<u32>,
    expected: &std::collections::HashMap<u32, ExpectedProcessIdentity>,
) -> Vec<(u32, u64)> {
    use std::collections::{HashMap, HashSet, VecDeque};

    let mut by_pid: HashMap<u32, &WindowsSnapshotEntry> = HashMap::with_capacity(entries.len());
    let mut children_by_ppid: HashMap<u32, Vec<&WindowsSnapshotEntry>> = HashMap::new();
    for entry in entries {
        if entry.pid == 0 {
            continue;
        }
        by_pid.insert(entry.pid, entry);
        if entry.parent_pid != 0 && entry.parent_pid != entry.pid {
            children_by_ppid
                .entry(entry.parent_pid)
                .or_default()
                .push(entry);
        }
    }

    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    let mut targets = Vec::new();

    for &root_pid in requested_roots {
        if protected.contains(&root_pid) || !visited.insert(root_pid) {
            continue;
        }
        let Some(root) = by_pid.get(&root_pid) else {
            continue;
        };
        if let Some(&identity) = expected.get(&root_pid)
            && root.creation_ticks > 0
            && !matches_expected_identity(root.creation_ticks, identity)
        {
            // The PID was reused between the upper-layer listing and this kill call;
            // skip both this process and any children under it.
            continue;
        }
        // Keep unqueryable roots (`creation_ticks == 0`) in `targets` so the caller receives a
        // visible failure, but never follow children when the parent's start time is unknown.
        targets.push((root.pid, root.creation_ticks));
        if root.creation_ticks > 0 {
            queue.push_back(*root);
        }
    }

    while let Some(parent) = queue.pop_front() {
        let Some(children) = children_by_ppid.get(&parent.pid) else {
            continue;
        };
        for &child in children {
            if protected.contains(&child.pid) || visited.contains(&child.pid) {
                continue;
            }
            // Windows creation timestamps come directly from `GetProcessTimes` (100ns ticks).
            // Require a known child creation time strictly at or after the parent's creation time.
            if child.creation_ticks == 0 || child.creation_ticks < parent.creation_ticks {
                continue;
            }
            visited.insert(child.pid);
            targets.push((child.pid, child.creation_ticks));
            queue.push_back(child);
        }
    }

    targets
}

#[cfg(any(windows, test))]
fn collect_followup_windows_children(
    entries: &[WindowsSnapshotEntry],
    killed_parents: &std::collections::HashMap<u32, u64>,
    already_handled: &std::collections::HashSet<u32>,
    protected: &std::collections::HashSet<u32>,
) -> Vec<(u32, u64)> {
    use std::collections::{HashMap, HashSet, VecDeque};

    let mut children_by_ppid: HashMap<u32, Vec<&WindowsSnapshotEntry>> = HashMap::new();
    for entry in entries {
        if entry.pid != 0 && entry.parent_pid != 0 && entry.parent_pid != entry.pid {
            children_by_ppid
                .entry(entry.parent_pid)
                .or_default()
                .push(entry);
        }
    }

    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    let mut targets = Vec::new();

    for (&parent_pid, &parent_creation_ticks) in killed_parents {
        if parent_creation_ticks == 0 {
            continue;
        }
        let Some(children) = children_by_ppid.get(&parent_pid) else {
            continue;
        };
        for &child in children {
            if protected.contains(&child.pid)
                || already_handled.contains(&child.pid)
                || visited.contains(&child.pid)
            {
                continue;
            }
            if child.creation_ticks == 0 || child.creation_ticks < parent_creation_ticks {
                continue;
            }
            visited.insert(child.pid);
            targets.push((child.pid, child.creation_ticks));
            queue.push_back(child);
        }
    }

    while let Some(parent) = queue.pop_front() {
        let Some(children) = children_by_ppid.get(&parent.pid) else {
            continue;
        };
        for &child in children {
            if protected.contains(&child.pid)
                || already_handled.contains(&child.pid)
                || visited.contains(&child.pid)
            {
                continue;
            }
            if child.creation_ticks == 0 || child.creation_ticks < parent.creation_ticks {
                continue;
            }
            visited.insert(child.pid);
            targets.push((child.pid, child.creation_ticks));
            queue.push_back(child);
        }
    }

    targets
}

// ---------------------------------------------------------------------------
// Windows implementation
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod platform_windows {
    use std::collections::{HashMap, HashSet};
    use std::ffi::c_void;
    use std::io;
    use std::mem::{align_of, size_of, zeroed};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use napi::bindgen_prelude::{Error, Result};
    use windows_sys::Win32::Foundation::{
        ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, FILETIME, HANDLE, INVALID_HANDLE_VALUE,
        STILL_ACTIVE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForMultipleObjects,
    };

    use super::busy::{NativeWindowsProcess, find_busy_windows_shell_pids};
    use super::{
        ExpectedProcessIdentity, MAX_PROCESS_ENTRIES, NativeKillTreeResult, NativeProcessRow,
        WindowsSnapshotEntry, build_protected_pids, collect_followup_windows_children,
        collect_windows_kill_targets, filetime_ticks_to_epoch_ms, normalize_windows_command_line,
    };

    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005_u32 as i32;
    const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023_u32 as i32;
    const INITIAL_CMDLINE_BYTES: usize = 4096;
    const MAX_CMDLINE_BYTES: usize = 256 * 1024;
    const MAXIMUM_WAIT_OBJECTS: usize = 64;
    const MAX_FOLLOWUP_SWEEPS: usize = 2;

    type NtQueryInformationProcessFn = unsafe extern "system" fn(
        process_handle: HANDLE,
        process_information_class: u32,
        process_information: *mut c_void,
        process_information_length: u32,
        return_length: *mut u32,
    ) -> i32;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *mut u16,
    }

    fn nt_query_information_process() -> Option<NtQueryInformationProcessFn> {
        static FN: OnceLock<Option<NtQueryInformationProcessFn>> = OnceLock::new();
        *FN.get_or_init(|| {
            const NTDLL: [u16; 10] = [
                b'n' as u16,
                b't' as u16,
                b'd' as u16,
                b'l' as u16,
                b'l' as u16,
                b'.' as u16,
                b'd' as u16,
                b'l' as u16,
                b'l' as u16,
                0,
            ];
            let module = unsafe { GetModuleHandleW(NTDLL.as_ptr()) };
            if module.is_null() {
                return None;
            }
            let proc =
                unsafe { GetProcAddress(module, c"NtQueryInformationProcess".as_ptr().cast()) }?;
            Some(unsafe {
                std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    NtQueryInformationProcessFn,
                >(proc)
            })
        })
    }

    fn decode_exe_name(buf: &[u16]) -> String {
        let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end]).trim().to_string()
    }

    fn snapshot_toolhelp() -> Result<Vec<NativeWindowsProcess>> {
        let raw_snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if raw_snap.is_null() || raw_snap == INVALID_HANDLE_VALUE {
            return Err(Error::from_reason("Failed to snapshot Windows processes"));
        }
        let snapshot = unsafe { OwnedHandle::from_raw_handle(raw_snap) };

        let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

        let mut rows = Vec::new();
        if unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) } == 0 {
            let err = io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
            if err == ERROR_NO_MORE_FILES {
                return Ok(rows);
            }
            return Err(Error::from_reason(
                "Failed to read first Windows process entry",
            ));
        }

        loop {
            rows.push(NativeWindowsProcess {
                pid: entry.th32ProcessID,
                parent_pid: entry.th32ParentProcessID,
                name: decode_exe_name(&entry.szExeFile),
            });
            if unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } == 0 {
                let err = io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
                if err == ERROR_NO_MORE_FILES {
                    break;
                }
                return Err(Error::from_reason("Failed to enumerate Windows processes"));
            }
            if rows.len() >= MAX_PROCESS_ENTRIES {
                return Err(Error::from_reason(
                    "Windows process snapshot exceeded entry limit",
                ));
            }
        }
        Ok(rows)
    }

    fn read_creation_ticks(handle: HANDLE) -> u64 {
        let mut creation: FILETIME = unsafe { zeroed() };
        let mut exit: FILETIME = unsafe { zeroed() };
        let mut kernel: FILETIME = unsafe { zeroed() };
        let mut user: FILETIME = unsafe { zeroed() };
        if unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) } == 0
        {
            return 0;
        }
        (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime)
    }

    fn read_command_line(handle: HANDLE, words: &mut Vec<usize>) -> Option<String> {
        let query = nt_query_information_process()?;
        let initial_words = INITIAL_CMDLINE_BYTES.div_ceil(size_of::<usize>());
        if words.len() < initial_words {
            words.resize(initial_words, 0);
        }

        for _ in 0..2 {
            let byte_len = words.len() * size_of::<usize>();
            let mut return_len: u32 = 0;
            let status = unsafe {
                query(
                    handle,
                    PROCESS_COMMAND_LINE_INFORMATION,
                    words.as_mut_ptr().cast::<c_void>(),
                    byte_len as u32,
                    &mut return_len,
                )
            };
            if status >= 0 {
                if byte_len < size_of::<UnicodeString>() {
                    return None;
                }
                let us = unsafe { *words.as_ptr().cast::<UnicodeString>() };
                if us.length == 0 || us.buffer.is_null() {
                    return Some(String::new());
                }
                let base = words.as_ptr() as usize;
                let buf_end = base.saturating_add(byte_len);
                let str_start = us.buffer as usize;
                let str_bytes = usize::from(us.length);
                if !str_bytes.is_multiple_of(2)
                    || !str_start.is_multiple_of(align_of::<u16>())
                    || str_start < base
                    || str_start.saturating_add(str_bytes) > buf_end
                {
                    return None;
                }
                let slice = unsafe { std::slice::from_raw_parts(us.buffer, str_bytes / 2) };
                let raw = String::from_utf16_lossy(slice);
                return Some(normalize_windows_command_line(&raw));
            }
            if matches!(
                status,
                STATUS_INFO_LENGTH_MISMATCH | STATUS_BUFFER_OVERFLOW | STATUS_BUFFER_TOO_SMALL
            ) {
                let needed = (return_len as usize)
                    .max(byte_len.saturating_mul(2))
                    .min(MAX_CMDLINE_BYTES);
                if needed <= byte_len {
                    return None;
                }
                words.resize(needed.div_ceil(size_of::<usize>()), 0);
                continue;
            }
            return None;
        }
        None
    }

    pub fn find_busy_windows_shells(shell_pids: Vec<u32>) -> Result<Vec<u32>> {
        if shell_pids.is_empty() {
            return Ok(Vec::new());
        }
        let entries = snapshot_toolhelp()?;
        Ok(find_busy_windows_shell_pids(&shell_pids, &entries))
    }

    pub fn list_windows_processes() -> Result<Vec<NativeWindowsProcess>> {
        let entries = snapshot_toolhelp()?;
        Ok(entries.into_iter().filter(|entry| entry.pid > 0).collect())
    }

    pub fn list_process_tree_rows(include_command: bool) -> Result<Vec<NativeProcessRow>> {
        let raw_entries = snapshot_toolhelp()?;
        let mut rows = Vec::with_capacity(raw_entries.len());
        let mut cmd_words = if include_command {
            vec![0usize; INITIAL_CMDLINE_BYTES.div_ceil(size_of::<usize>())]
        } else {
            Vec::new()
        };

        for entry in raw_entries {
            if entry.pid == 0 {
                continue;
            }
            let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.pid) };
            let (creation_ticks, started_at_ms, command) = if handle.is_null() {
                (0u64, 0u64, include_command.then(String::new))
            } else {
                let owned = unsafe { OwnedHandle::from_raw_handle(handle) };
                let ticks = read_creation_ticks(owned.as_raw_handle());
                let started = filetime_ticks_to_epoch_ms(ticks);
                let cmd = if include_command {
                    Some(
                        read_command_line(owned.as_raw_handle(), &mut cmd_words)
                            .unwrap_or_default(),
                    )
                } else {
                    None
                };
                (ticks, started, cmd)
            };

            rows.push(NativeProcessRow {
                pid: entry.pid,
                ppid: entry.parent_pid,
                pgid: entry.pid,
                started_at: started_at_ms as f64,
                command,
                creation_ticks: (creation_ticks > 0).then(|| creation_ticks.to_string()),
            });
        }
        Ok(rows)
    }

    fn snapshot_with_times() -> Result<Vec<WindowsSnapshotEntry>> {
        let raw_entries = snapshot_toolhelp()?;
        let mut out = Vec::with_capacity(raw_entries.len());
        for entry in raw_entries {
            let creation_ticks = if entry.pid == 0 {
                0
            } else {
                let handle =
                    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.pid) };
                if handle.is_null() {
                    0
                } else {
                    let owned = unsafe { OwnedHandle::from_raw_handle(handle) };
                    read_creation_ticks(owned.as_raw_handle())
                }
            };
            out.push(WindowsSnapshotEntry {
                pid: entry.pid,
                parent_pid: entry.parent_pid,
                creation_ticks,
            });
        }
        Ok(out)
    }

    enum TerminateAttempt {
        Terminated(OwnedHandle),
        AlreadyExited,
        PidReused,
        Failed,
    }

    fn terminate_verified_pid(pid: u32, expected_creation_ticks: u64) -> TerminateAttempt {
        // Never terminate a process whose creation time could not be confirmed.
        if expected_creation_ticks == 0 {
            return TerminateAttempt::Failed;
        }

        let raw = unsafe {
            OpenProcess(
                PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        if raw.is_null() {
            let err = io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
            return if err == ERROR_INVALID_PARAMETER {
                TerminateAttempt::AlreadyExited
            } else {
                TerminateAttempt::Failed
            };
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };

        // Close snapshot -> OpenProcess TOCTOU window with exact 100ns FILETIME equality.
        let actual_creation_ticks = read_creation_ticks(handle.as_raw_handle());
        if actual_creation_ticks == 0 {
            return TerminateAttempt::Failed;
        }
        if actual_creation_ticks != expected_creation_ticks {
            return TerminateAttempt::PidReused;
        }

        if unsafe { TerminateProcess(handle.as_raw_handle(), 1) } != 0 {
            return TerminateAttempt::Terminated(handle);
        }

        let mut exit_code: u32 = STILL_ACTIVE as u32;
        if unsafe { GetExitCodeProcess(handle.as_raw_handle(), &mut exit_code) } != 0
            && exit_code != STILL_ACTIVE as u32
        {
            return TerminateAttempt::AlreadyExited;
        }
        TerminateAttempt::Failed
    }

    struct KillState {
        timeout_ms: u32,
        deadline: Instant,
        handles: Vec<OwnedHandle>,
        terminated: u32,
        timed_out: bool,
        failed_pids: Vec<u32>,
        handled_pids: HashSet<u32>,
        killed_parents: HashMap<u32, u64>,
    }

    impl KillState {
        fn new(timeout_ms: u32, deadline: Instant, capacity: usize) -> Self {
            Self {
                timeout_ms,
                deadline,
                handles: Vec::with_capacity(capacity),
                terminated: 0,
                timed_out: false,
                failed_pids: Vec::new(),
                handled_pids: HashSet::new(),
                killed_parents: HashMap::new(),
            }
        }

        fn apply(&mut self, targets: Vec<(u32, u64)>) {
            for (pid, creation_ticks) in targets {
                if self.timeout_ms > 0 && Instant::now() >= self.deadline {
                    self.timed_out = true;
                    break;
                }
                self.handled_pids.insert(pid);
                match terminate_verified_pid(pid, creation_ticks) {
                    TerminateAttempt::Terminated(handle) => {
                        self.terminated = self.terminated.saturating_add(1);
                        self.killed_parents.insert(pid, creation_ticks);
                        self.handles.push(handle);
                    }
                    TerminateAttempt::AlreadyExited => {
                        // A root/parent that exited right before TerminateProcess may still
                        // have just spawned children carrying its PID as parent_pid.
                        if creation_ticks > 0 {
                            self.killed_parents.insert(pid, creation_ticks);
                        }
                    }
                    TerminateAttempt::PidReused => {}
                    TerminateAttempt::Failed => {
                        self.failed_pids.push(pid);
                    }
                }
            }
        }
    }

    pub fn kill_windows_process_tree(
        pids: Vec<u32>,
        timeout_ms: u32,
        expected: HashMap<u32, ExpectedProcessIdentity>,
    ) -> Result<NativeKillTreeResult> {
        let self_pid = std::process::id();
        let requested: Vec<u32> = pids
            .into_iter()
            .filter(|&pid| pid != 0 && pid != 4 && pid != self_pid)
            .collect();
        if requested.is_empty() {
            return Ok(NativeKillTreeResult {
                terminated: 0,
                timed_out: false,
                failed_pids: Vec::new(),
            });
        }

        let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
        let entries = snapshot_with_times()?;
        let protected = build_protected_pids(&entries, self_pid);
        let initial_targets =
            collect_windows_kill_targets(&entries, &requested, &protected, &expected);

        if initial_targets.is_empty() {
            return Ok(NativeKillTreeResult {
                terminated: 0,
                timed_out: false,
                failed_pids: Vec::new(),
            });
        }

        let mut state = KillState::new(timeout_ms, deadline, initial_targets.len());
        state.apply(initial_targets);

        // Follow-up sweeps catch grandchildren spawned between the first snapshot
        // and parent termination, without following reused PIDs.
        for _ in 0..MAX_FOLLOWUP_SWEEPS {
            if state.timed_out || state.killed_parents.is_empty() {
                break;
            }
            if timeout_ms > 0 && Instant::now() >= deadline {
                state.timed_out = true;
                break;
            }
            let follow_entries = snapshot_with_times()?;
            let follow_targets = collect_followup_windows_children(
                &follow_entries,
                &state.killed_parents,
                &state.handled_pids,
                &protected,
            );
            if follow_targets.is_empty() {
                break;
            }
            state.apply(follow_targets);
        }

        // Wait for all terminated process handles to reach signaled state within the budget.
        if !state.timed_out && !state.handles.is_empty() {
            let raw_handles: Vec<HANDLE> = state
                .handles
                .iter()
                .map(AsRawHandle::as_raw_handle)
                .collect();
            for chunk in raw_handles.chunks(MAXIMUM_WAIT_OBJECTS) {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let wait_ms = remaining.as_millis().min(u128::from(u32::MAX - 1)) as u32;
                let rc = unsafe {
                    WaitForMultipleObjects(chunk.len() as u32, chunk.as_ptr(), 1, wait_ms)
                };
                if rc == WAIT_OBJECT_0 {
                    continue;
                }
                if rc == WAIT_TIMEOUT {
                    state.timed_out = true;
                    break;
                }
                return Err(Error::from_reason(
                    "Failed while waiting for terminated Windows processes",
                ));
            }
        }

        Ok(NativeKillTreeResult {
            terminated: state.terminated,
            timed_out: state.timed_out,
            failed_pids: state.failed_pids,
        })
    }
}

// ---------------------------------------------------------------------------
// Linux implementation
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
mod platform_linux {
    use std::fs::{self, File};
    use std::io::Read;
    use std::path::Path;

    use napi::bindgen_prelude::{Error, Result};

    use super::busy::{
        NativeUnixBusyTerminalResult, UnixProcessMeta, ValidatedUnixTerminalInput,
        compute_unix_busy_terminals,
    };
    use super::{
        MAX_PROC_CMDLINE_BYTES, MAX_PROC_STAT_BYTES, MAX_PROCESS_ENTRIES, NativeProcessRow,
        is_dead_unix_state, linux_start_time_ms, parse_linux_btime, parse_linux_cmdline_bytes,
        parse_linux_proc_stat,
    };

    fn read_bounded(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
        let file = File::open(path).ok()?;
        let mut buf = Vec::new();
        file.take(max_bytes as u64).read_to_end(&mut buf).ok()?;
        Some(buf)
    }

    fn read_bounded_string(path: &Path, max_bytes: usize) -> Option<String> {
        let bytes = read_bounded(path, max_bytes)?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn boot_time_secs() -> u64 {
        read_bounded_string(Path::new("/proc/stat"), MAX_PROC_STAT_BYTES)
            .and_then(|text| parse_linux_btime(&text))
            .unwrap_or(0)
    }

    fn clk_tck() -> u64 {
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        if ticks > 0 { ticks as u64 } else { 100 }
    }

    fn enumerate_proc_pids() -> Result<Vec<u32>> {
        let dir = fs::read_dir("/proc").map_err(|_| Error::from_reason("Failed to read /proc"))?;
        let mut pids = Vec::new();
        for entry in dir.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if let Ok(pid) = name_str.parse::<u32>()
                && pid > 0
            {
                pids.push(pid);
                if pids.len() >= MAX_PROCESS_ENTRIES {
                    break;
                }
            }
        }
        Ok(pids)
    }

    pub fn collect_unix_busy_terminals(
        terminals: Vec<ValidatedUnixTerminalInput>,
        exclude_pids: Vec<u32>,
    ) -> Result<Vec<NativeUnixBusyTerminalResult>> {
        if terminals.is_empty() {
            return Ok(Vec::new());
        }
        let pids = enumerate_proc_pids()?;
        let mut processes = Vec::with_capacity(pids.len());
        for pid in pids {
            let stat_path = format!("/proc/{pid}/stat");
            let Some(stat_text) = read_bounded_string(Path::new(&stat_path), MAX_PROC_STAT_BYTES)
            else {
                continue;
            };
            let Some(parsed) = parse_linux_proc_stat(&stat_text, Some(pid)) else {
                continue;
            };
            if is_dead_unix_state(&parsed.state) {
                continue;
            }
            processes.push(UnixProcessMeta {
                pid: parsed.pid,
                ppid: parsed.ppid,
                pgrp: parsed.pgrp,
                tpgid: parsed.tpgid,
                state: parsed.state,
                comm: parsed.comm,
            });
        }
        Ok(compute_unix_busy_terminals(
            &terminals,
            &processes,
            &exclude_pids,
            |pid, comm| {
                let cmd_path = format!("/proc/{pid}/cmdline");
                let cmd_bytes =
                    read_bounded(Path::new(&cmd_path), MAX_PROC_CMDLINE_BYTES).unwrap_or_default();
                (
                    comm.to_string(),
                    parse_linux_cmdline_bytes(&cmd_bytes, comm),
                )
            },
        ))
    }

    pub fn list_process_tree_rows(include_command: bool) -> Result<Vec<NativeProcessRow>> {
        let btime = boot_time_secs();
        let ticks_per_sec = clk_tck();
        let pids = enumerate_proc_pids()?;
        let mut out = Vec::with_capacity(pids.len());
        for pid in pids {
            let stat_path = format!("/proc/{pid}/stat");
            let Some(stat_text) = read_bounded_string(Path::new(&stat_path), MAX_PROC_STAT_BYTES)
            else {
                continue;
            };
            let Some(parsed) = parse_linux_proc_stat(&stat_text, Some(pid)) else {
                continue;
            };
            let started_at = parsed
                .start_ticks
                .map(|ticks| linux_start_time_ms(btime, ticks, ticks_per_sec))
                .unwrap_or(0.0);
            let command = if include_command {
                let cmd_path = format!("/proc/{pid}/cmdline");
                let cmd_bytes =
                    read_bounded(Path::new(&cmd_path), MAX_PROC_CMDLINE_BYTES).unwrap_or_default();
                let argv = parse_linux_cmdline_bytes(&cmd_bytes, &parsed.comm);
                Some(argv.join(" "))
            } else {
                None
            };
            out.push(NativeProcessRow {
                pid: parsed.pid,
                ppid: parsed.ppid,
                pgid: parsed.pgrp,
                started_at,
                command,
                creation_ticks: None,
            });
        }
        Ok(out)
    }

    pub fn read_foreground_command_line(shell_pid: u32) -> Option<Vec<String>> {
        if shell_pid == 0 {
            return None;
        }
        let stat_path = format!("/proc/{shell_pid}/stat");
        let stat_text = read_bounded_string(Path::new(&stat_path), MAX_PROC_STAT_BYTES)?;
        let parsed = parse_linux_proc_stat(&stat_text, Some(shell_pid))?;
        let tpgid = parsed.tpgid?;
        let cmd_path = format!("/proc/{tpgid}/cmdline");
        let cmd_bytes = read_bounded(Path::new(&cmd_path), MAX_PROC_CMDLINE_BYTES)?;
        let argv: Vec<String> = cmd_bytes
            .split(|&b| b == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect();
        (!argv.is_empty()).then_some(argv)
    }

    pub fn read_process_identity(pid: u32) -> Option<super::UnixProcessIdentity> {
        if pid == 0 {
            return None;
        }
        let stat_path = format!("/proc/{pid}/stat");
        let stat_text = read_bounded_string(Path::new(&stat_path), MAX_PROC_STAT_BYTES)?;
        let parsed = parse_linux_proc_stat(&stat_text, Some(pid))?;
        let started_at_ms = parsed
            .start_ticks
            .map(|ticks| linux_start_time_ms(boot_time_secs(), ticks, clk_tck()))
            .unwrap_or(0.0);
        Some(super::UnixProcessIdentity {
            started_at_ms,
            pgid: parsed.pgrp,
            dead: is_dead_unix_state(&parsed.state),
        })
    }
}

// ---------------------------------------------------------------------------
// macOS implementation
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod platform_macos {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::ptr::null_mut;
    use std::sync::OnceLock;

    use napi::bindgen_prelude::{Error, Result};

    use super::busy::{
        NativeUnixBusyTerminalResult, UnixProcessMeta, ValidatedUnixTerminalInput,
        compute_unix_busy_terminals,
    };
    use super::{
        MAX_MACOS_PROCARGS_BYTES, MAX_PROCESS_ENTRIES, NativeProcessRow,
        comm_from_argv_or_fallback, is_dead_unix_state, macos_status_label, parse_macos_procargs2,
    };

    fn macos_argmax() -> usize {
        static ARGMAX: OnceLock<usize> = OnceLock::new();
        *ARGMAX.get_or_init(|| {
            let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
            let mut argmax: libc::c_int = 0;
            let mut len = size_of::<libc::c_int>();
            let rc = unsafe {
                libc::sysctl(
                    mib.as_mut_ptr(),
                    mib.len() as libc::c_uint,
                    (&raw mut argmax).cast::<c_void>(),
                    &mut len,
                    null_mut(),
                    0,
                )
            };
            if rc == 0 && argmax > 0 {
                (argmax as usize).clamp(4096, MAX_MACOS_PROCARGS_BYTES)
            } else {
                MAX_MACOS_PROCARGS_BYTES
            }
        })
    }

    fn c_char_slice_to_string(chars: &[libc::c_char]) -> String {
        let bytes: Vec<u8> = chars
            .iter()
            .take_while(|&&ch| ch != 0)
            .map(|&ch| ch as u8)
            .collect();
        String::from_utf8_lossy(&bytes).trim().to_string()
    }

    fn proc_bsdinfo_for_pid(pid: libc::pid_t) -> Option<libc::proc_bsdinfo> {
        if pid <= 0 {
            return None;
        }
        let mut info: libc::proc_bsdinfo = unsafe { zeroed() };
        let expected = size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let rc = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&raw mut info).cast::<c_void>(),
                expected,
            )
        };
        (rc == expected).then_some(info)
    }

    fn proc_name_for_pid(pid: libc::pid_t) -> Option<String> {
        if pid <= 0 {
            return None;
        }
        let mut buf = [0u8; 256];
        let len =
            unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast::<c_void>(), buf.len() as u32) };
        if len <= 0 {
            return None;
        }
        let slice = &buf[..(len as usize).min(buf.len())];
        let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
        let name = String::from_utf8_lossy(&slice[..end]).trim().to_string();
        (!name.is_empty()).then_some(name)
    }

    fn read_proc_args_into(pid: libc::pid_t, buf: &mut Vec<u8>) -> Option<Vec<String>> {
        if pid <= 0 {
            return None;
        }
        let cap = macos_argmax();
        if buf.len() < cap {
            buf.resize(cap, 0);
        }
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        let mut size = buf.len();
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                buf.as_mut_ptr().cast::<c_void>(),
                &mut size,
                null_mut(),
                0,
            )
        };
        if rc != 0 || size < 4 {
            return None;
        }
        parse_macos_procargs2(&buf[..size.min(buf.len())])
    }

    fn list_all_pids() -> Result<Vec<libc::pid_t>> {
        let count = unsafe { libc::proc_listallpids(null_mut(), 0) };
        if count <= 0 {
            return Err(Error::from_reason("Failed to enumerate macOS processes"));
        }
        let cap = (count as usize)
            .saturating_add(128)
            .min(MAX_PROCESS_ENTRIES);
        let mut pids = vec![0 as libc::pid_t; cap];
        let filled = unsafe {
            libc::proc_listallpids(
                pids.as_mut_ptr().cast::<c_void>(),
                (pids.len() * size_of::<libc::pid_t>()) as libc::c_int,
            )
        };
        if filled <= 0 {
            return Err(Error::from_reason("Failed to list macOS processes"));
        }
        pids.truncate((filled as usize).min(pids.len()));
        Ok(pids)
    }

    fn fallback_name(info: &libc::proc_bsdinfo) -> String {
        let name = c_char_slice_to_string(&info.pbi_name);
        if !name.is_empty() {
            return name;
        }
        c_char_slice_to_string(&info.pbi_comm)
    }

    pub fn collect_unix_busy_terminals(
        terminals: Vec<ValidatedUnixTerminalInput>,
        exclude_pids: Vec<u32>,
    ) -> Result<Vec<NativeUnixBusyTerminalResult>> {
        if terminals.is_empty() {
            return Ok(Vec::new());
        }
        let pids = list_all_pids()?;
        let mut processes = Vec::with_capacity(pids.len());

        for pid in pids {
            if pid <= 0 {
                continue;
            }
            let Some(info) = proc_bsdinfo_for_pid(pid) else {
                continue;
            };
            let state = macos_status_label(info.pbi_status);
            if is_dead_unix_state(state) {
                continue;
            }
            let tpgid = (info.e_tpgid > 0 && (info.e_tpgid as i32) > 0).then_some(info.e_tpgid);
            processes.push(UnixProcessMeta {
                pid: info.pbi_pid,
                ppid: info.pbi_ppid,
                pgrp: info.pbi_pgid,
                tpgid,
                state: state.to_string(),
                comm: fallback_name(&info),
            });
        }

        let mut args_buf = Vec::new();
        Ok(compute_unix_busy_terminals(
            &terminals,
            &processes,
            &exclude_pids,
            |pid, fallback| {
                let argv = i32::try_from(pid)
                    .ok()
                    .and_then(|raw_pid| read_proc_args_into(raw_pid, &mut args_buf))
                    .unwrap_or_else(|| {
                        if fallback.is_empty() {
                            Vec::new()
                        } else {
                            vec![fallback.to_string()]
                        }
                    });
                let comm = comm_from_argv_or_fallback(&argv, fallback);
                (comm, argv)
            },
        ))
    }

    pub fn list_process_tree_rows(include_command: bool) -> Result<Vec<NativeProcessRow>> {
        let pids = list_all_pids()?;
        let mut out = Vec::with_capacity(pids.len());
        let mut args_buf = if include_command {
            vec![0u8; macos_argmax()]
        } else {
            Vec::new()
        };

        for pid in pids {
            if pid <= 0 {
                continue;
            }
            let Some(info) = proc_bsdinfo_for_pid(pid) else {
                continue;
            };
            let started_at =
                (info.pbi_start_tvsec as f64) * 1_000.0 + (info.pbi_start_tvusec as f64) / 1_000.0;
            let command = if include_command {
                let cmd = read_proc_args_into(pid, &mut args_buf)
                    .map(|argv| argv.join(" "))
                    .unwrap_or_else(|| fallback_name(&info));
                Some(cmd)
            } else {
                None
            };
            out.push(NativeProcessRow {
                pid: info.pbi_pid,
                ppid: info.pbi_ppid,
                pgid: info.pbi_pgid,
                started_at,
                command,
                creation_ticks: None,
            });
        }
        Ok(out)
    }

    pub fn read_foreground_command_line(shell_pid: u32) -> Option<Vec<String>> {
        let pid = i32::try_from(shell_pid).ok()?;
        let info = proc_bsdinfo_for_pid(pid)?;
        let tpgid = info.e_tpgid as i32;
        if tpgid <= 0 {
            return None;
        }
        let mut buf = vec![0u8; macos_argmax()];
        if let Some(argv) = read_proc_args_into(tpgid, &mut buf) {
            return Some(argv);
        }
        proc_name_for_pid(tpgid).map(|name| vec![name])
    }

    pub fn read_process_identity(pid: u32) -> Option<super::UnixProcessIdentity> {
        let raw_pid = i32::try_from(pid).ok()?;
        let info = proc_bsdinfo_for_pid(raw_pid)?;
        let started_at_ms =
            (info.pbi_start_tvsec as f64) * 1_000.0 + (info.pbi_start_tvusec as f64) / 1_000.0;
        let dead = is_dead_unix_state(macos_status_label(info.pbi_status));
        Some(super::UnixProcessIdentity {
            started_at_ms,
            pgid: info.pbi_pgid,
            dead,
        })
    }
}

// ---------------------------------------------------------------------------
// Platform dispatch
// ---------------------------------------------------------------------------

fn find_busy_windows_shells_sync(shell_pids: Vec<u32>) -> Result<Vec<u32>> {
    #[cfg(windows)]
    {
        platform_windows::find_busy_windows_shells(shell_pids)
    }
    #[cfg(not(windows))]
    {
        let _ = shell_pids;
        Err(Error::from_reason(
            "Windows busy shell detection is only supported on Windows",
        ))
    }
}

fn list_windows_processes_sync() -> Result<Vec<NativeWindowsProcess>> {
    #[cfg(windows)]
    {
        platform_windows::list_windows_processes()
    }
    #[cfg(not(windows))]
    {
        Err(Error::from_reason(
            "Windows process listing is only supported on Windows",
        ))
    }
}

fn collect_unix_busy_terminals_sync(
    terminals: Vec<busy::ValidatedUnixTerminalInput>,
    exclude_pids: Vec<u32>,
) -> Result<Vec<NativeUnixBusyTerminalResult>> {
    #[cfg(target_os = "linux")]
    {
        platform_linux::collect_unix_busy_terminals(terminals, exclude_pids)
    }
    #[cfg(target_os = "macos")]
    {
        platform_macos::collect_unix_busy_terminals(terminals, exclude_pids)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (terminals, exclude_pids);
        Err(Error::from_reason(
            "Unix busy terminal detection is only supported on Linux and macOS",
        ))
    }
}

fn list_process_tree_rows_sync(include_command: bool) -> Result<Vec<NativeProcessRow>> {
    #[cfg(windows)]
    {
        platform_windows::list_process_tree_rows(include_command)
    }
    #[cfg(target_os = "linux")]
    {
        platform_linux::list_process_tree_rows(include_command)
    }
    #[cfg(target_os = "macos")]
    {
        platform_macos::list_process_tree_rows(include_command)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = include_command;
        Err(Error::from_reason(
            "Process tree listing is not supported on this platform",
        ))
    }
}

fn kill_windows_process_tree_sync(
    pids: Vec<u32>,
    timeout_ms: u32,
    expected: std::collections::HashMap<u32, ExpectedProcessIdentity>,
) -> Result<NativeKillTreeResult> {
    #[cfg(windows)]
    {
        platform_windows::kill_windows_process_tree(pids, timeout_ms, expected)
    }
    #[cfg(not(windows))]
    {
        let _ = (pids, timeout_ms, expected);
        Err(Error::from_reason(
            "Windows process tree termination is only supported on Windows",
        ))
    }
}

fn read_foreground_command_line_sync(shell_pid: u32) -> Option<Vec<String>> {
    #[cfg(target_os = "linux")]
    {
        platform_linux::read_foreground_command_line(shell_pid)
    }
    #[cfg(target_os = "macos")]
    {
        platform_macos::read_foreground_command_line(shell_pid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = shell_pid;
        None
    }
}

#[cfg(unix)]
pub(super) fn read_unix_process_identity_sync(pid: u32) -> Option<UnixProcessIdentity> {
    #[cfg(target_os = "linux")]
    {
        platform_linux::read_process_identity(pid)
    }
    #[cfg(target_os = "macos")]
    {
        platform_macos::read_process_identity(pid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

fn read_tty_modes_sync(device: &str) -> Option<NativeTtyModes> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::mem::zeroed;
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

        if !is_valid_tty_device(device) {
            return None;
        }
        let c_path = CString::new(device.as_bytes()).ok()?;
        let raw_fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_RDONLY | libc::O_NOCTTY | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if raw_fd < 0 {
            return None;
        }
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        let mut termios: libc::termios = unsafe { zeroed() };
        if unsafe { libc::tcgetattr(fd.as_raw_fd(), &mut termios) } != 0 {
            return None;
        }
        Some(NativeTtyModes {
            echo: (termios.c_lflag & libc::ECHO) != 0,
            icanon: (termios.c_lflag & libc::ICANON) != 0,
        })
    }
    #[cfg(not(unix))]
    {
        let _ = device;
        None
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::*;

    #[test]
    fn parses_linux_proc_stat_with_spaces_parentheses_and_start_ticks() {
        let stat = "1234 (my (app) v2) S 567 1234 567 34816 9999 4194304 10 0 0 0 1 2 0 0 20 0 1 0 54321 1000 50";
        let parsed = parse_linux_proc_stat(stat, Some(1234)).expect("parse stat");
        assert_eq!(parsed.pid, 1234);
        assert_eq!(parsed.comm, "my (app) v2");
        assert_eq!(parsed.state, "S");
        assert_eq!(parsed.ppid, 567);
        assert_eq!(parsed.pgrp, 1234);
        assert_eq!(parsed.tpgid, Some(9999));
        assert_eq!(parsed.start_ticks, Some(54321));
        assert!(parse_linux_proc_stat(stat, Some(9999)).is_none());

        let no_tty = "42 (kworker/0:1) I 2 0 0 0 -1";
        let parsed_no_tty = parse_linux_proc_stat(no_tty, Some(42)).expect("parse short stat");
        assert_eq!(parsed_no_tty.tpgid, None);
        assert_eq!(parsed_no_tty.start_ticks, None);
    }

    #[test]
    fn parses_linux_cmdline_and_btime() {
        assert_eq!(
            parse_linux_cmdline_bytes(b"python3\0-m\0http.server\0", "python3"),
            vec!["python3", "-m", "http.server"]
        );
        assert_eq!(parse_linux_cmdline_bytes(b"", "zsh"), vec!["zsh"]);
        assert_eq!(
            parse_linux_btime("cpu  1 2 3\nbtime 1700000000\nprocs_running 2\n"),
            Some(1_700_000_000)
        );
        assert_eq!(
            linux_start_time_ms(1_700_000_000, 250, 100),
            1_700_000_002_500.0
        );
    }

    #[test]
    fn parses_macos_procargs2_without_reading_envp() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&3i32.to_ne_bytes());
        buf.extend_from_slice(b"/usr/bin/python3\0\0\0");
        buf.extend_from_slice(b"python3\0-m\0http.server\0");
        buf.extend_from_slice(b"SECRET_TOKEN=must_not_appear\0");

        let argv = parse_macos_procargs2(&buf).expect("parse procargs2");
        assert_eq!(argv, vec!["python3", "-m", "http.server"]);
        assert_eq!(comm_from_argv_or_fallback(&argv, "fallback"), "python3");
        assert_eq!(
            comm_from_argv_or_fallback(&["-zsh".into()], "fallback"),
            "zsh"
        );
        assert_eq!(macos_status_label(5), "Z");
        assert!(is_dead_unix_state("Z"));
        assert!(is_dead_unix_state("x"));
        assert!(!is_dead_unix_state("S+"));
    }

    #[test]
    fn validates_tty_device_paths() {
        assert!(is_valid_tty_device("/dev/pts/3"));
        assert!(is_valid_tty_device("/dev/ttys004"));
        assert!(!is_valid_tty_device("/dev/"));
        assert!(!is_valid_tty_device("/tmp/tty"));
        assert!(!is_valid_tty_device("/dev/../etc/passwd"));
        assert!(!is_valid_tty_device("/dev/pts/3\0bad"));
    }

    #[test]
    fn rejects_invalid_and_oversized_pids_before_u32_conversion() {
        assert_eq!(parse_pid_f64(1.0).unwrap(), 1);
        assert_eq!(parse_pid_f64(f64::from(u32::MAX)).unwrap(), u32::MAX);

        for invalid in [
            0.0,
            -1.0,
            1.5,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::from(u32::MAX) + 1.0,
            f64::from(u32::MAX) + 1234.0,
        ] {
            assert!(parse_pid_f64(invalid).is_err(), "should reject {invalid}");
        }
    }

    #[test]
    fn windows_kill_tree_protects_self_ancestors_and_enforces_strict_creation_order() {
        let entries = vec![
            WindowsSnapshotEntry {
                pid: 4,
                parent_pid: 0,
                creation_ticks: 10_000_000,
            },
            WindowsSnapshotEntry {
                pid: 100,
                parent_pid: 4,
                creation_ticks: 20_000_000,
            },
            WindowsSnapshotEntry {
                pid: 200,
                parent_pid: 100,
                creation_ticks: 30_000_000,
            },
            // Target shell and legitimate descendant.
            WindowsSnapshotEntry {
                pid: 500,
                parent_pid: 200,
                creation_ticks: 500_000_000,
            },
            WindowsSnapshotEntry {
                pid: 501,
                parent_pid: 500,
                creation_ticks: 510_000_000,
            },
            // Older unrelated process created only 500ms (< 2s) before reused parent PID 500.
            WindowsSnapshotEntry {
                pid: 502,
                parent_pid: 500,
                creation_ticks: 495_000_000,
            },
            // Unqueryable child (creation_ticks == 0) must not be blindly terminated.
            WindowsSnapshotEntry {
                pid: 504,
                parent_pid: 500,
                creation_ticks: 0,
            },
            // Unqueryable requested root is surfaced for failure reporting, without traversing children.
            WindowsSnapshotEntry {
                pid: 550,
                parent_pid: 200,
                creation_ticks: 0,
            },
            WindowsSnapshotEntry {
                pid: 551,
                parent_pid: 550,
                creation_ticks: 520_000_000,
            },
            // Unrelated sibling process.
            WindowsSnapshotEntry {
                pid: 600,
                parent_pid: 100,
                creation_ticks: 550_000_000,
            },
        ];

        let protected = build_protected_pids(&entries, 200);
        assert!(protected.contains(&0));
        assert!(protected.contains(&4));
        assert!(protected.contains(&100));
        assert!(protected.contains(&200));
        assert!(!protected.contains(&500));

        let no_expected = HashMap::new();
        let targets = collect_windows_kill_targets(
            &entries,
            &[4, 100, 200, 500, 550],
            &protected,
            &no_expected,
        );
        assert_eq!(
            targets,
            vec![(500, 500_000_000), (550, 0), (501, 510_000_000)]
        );

        // Upper-layer exact-tick mismatch (even by 1 tick = 100ns) skips reused root & subtree.
        let mismatched_exact =
            HashMap::from([(500, ExpectedProcessIdentity::ExactTicks(500_000_001))]);
        assert!(
            collect_windows_kill_targets(&entries, &[500], &protected, &mismatched_exact)
                .is_empty()
        );

        // Upper-layer exact-tick match proceeds with root and verified children.
        let matched_exact =
            HashMap::from([(500, ExpectedProcessIdentity::ExactTicks(500_000_000))]);
        assert_eq!(
            collect_windows_kill_targets(&entries, &[500], &protected, &matched_exact),
            vec![(500, 500_000_000), (501, 510_000_000)]
        );

        // Upper-layer approximate startedAtMs rejects reused PIDs outside tolerance.
        let real_ticks = 133_500_000_000_000_000u64;
        let real_ms = filetime_ticks_to_epoch_ms(real_ticks);
        let timed_entries = vec![WindowsSnapshotEntry {
            pid: 700,
            parent_pid: 200,
            creation_ticks: real_ticks,
        }];
        let bad_ms = HashMap::from([(700, ExpectedProcessIdentity::StartedAtMs(real_ms - 5_000))]);
        assert!(
            collect_windows_kill_targets(&timed_entries, &[700], &protected, &bad_ms).is_empty()
        );
        let ok_ms = HashMap::from([(700, ExpectedProcessIdentity::StartedAtMs(real_ms - 500))]);
        assert_eq!(
            collect_windows_kill_targets(&timed_entries, &[700], &protected, &ok_ms),
            vec![(700, real_ticks)]
        );

        // Follow-up sweep catches a newly spawned grandchild under killed parent 500
        // while ignoring older-by-500ms process 502, unqueryable 504, and unrelated 600.
        let mut follow_entries = entries.clone();
        follow_entries.push(WindowsSnapshotEntry {
            pid: 503,
            parent_pid: 500,
            creation_ticks: 520_000_000,
        });
        let killed_parents = HashMap::from([(500, 500_000_000), (501, 510_000_000)]);
        let already_handled = HashSet::from([500, 501]);
        let follow = collect_followup_windows_children(
            &follow_entries,
            &killed_parents,
            &already_handled,
            &protected,
        );
        assert_eq!(follow, vec![(503, 520_000_000)]);
    }

    #[test]
    fn normalizes_windows_command_line_and_filetime() {
        assert_eq!(
            normalize_windows_command_line("  node.exe\t\tserver.js\r\n--port 3000  "),
            "node.exe server.js --port 3000"
        );
        // 133500000000000000 ticks -> 13350000000000 ms - 11644473600000 ms = 1705526400000 ms.
        assert_eq!(
            filetime_ticks_to_epoch_ms(133_500_000_000_000_000),
            1_705_526_400_000
        );
        assert_eq!(filetime_ticks_to_epoch_ms(0), 0);
    }

    #[cfg(windows)]
    #[test]
    fn windows_live_snapshot_includes_current_process() {
        let self_pid = std::process::id();
        assert!(
            find_busy_windows_shells_sync(Vec::new())
                .expect("empty shells")
                .is_empty()
        );

        let processes = list_windows_processes_sync().expect("list windows processes");
        let self_process = processes
            .iter()
            .find(|proc| proc.pid == self_pid)
            .expect("current process in windows process snapshot");
        assert!(!self_process.name.is_empty());

        let rows = list_process_tree_rows_sync(true).expect("list process tree rows");
        let self_row = rows
            .iter()
            .find(|row| row.pid == self_pid)
            .expect("current process in process tree rows");
        assert!(self_row.started_at > 0.0);
        assert!(
            self_row
                .creation_ticks
                .as_deref()
                .is_some_and(|t| t.parse::<u64>().is_ok_and(|v| v > 0))
        );
        assert!(self_row.command.as_deref().is_some_and(|c| !c.is_empty()));

        // Never kills self or invalid PIDs.
        let safe = kill_windows_process_tree_sync(vec![0, 4, self_pid], 500, HashMap::new())
            .expect("safe kill self/system");
        assert_eq!(safe.terminated, 0);
        assert!(!safe.timed_out);
        assert!(safe.failed_pids.is_empty());
    }
}
