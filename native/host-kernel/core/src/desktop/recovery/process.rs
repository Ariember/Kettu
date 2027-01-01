//! Stale `state/agent-processes.json` pruning backed by real OS process probes.
//!
//! Never kills any PID. Removes entries only when the OS confirms the process
//! exited or its PID was reused (start-time mismatch beyond `START_SLACK_MS`),
//! preserving genuinely active or unverifiable entries for retry.

use std::path::Path;

use serde_json::{Map, Value, json};

use super::fs_safe::{
    ERR_HOST_START_FAILED, ERR_REQUEST_FAILED, MAX_SAFE_INT, read_safe_bytes,
    write_state_file_checked,
};

const AGENT_PROCESSES_VERSION: u64 = 1;
const MAX_AGENT_PROCESSES: usize = 10_000;
const MAX_AGENT_PROCESSES_BYTES: usize = 4 * 1024 * 1024;
/// Matches `START_SLACK_MS` in `src/agent-host/process-tree.ts`.
pub(super) const START_SLACK_MS: u64 = 2_000;

#[cfg(any(windows, test))]
const FILETIME_EPOCH_MS: u64 = 11_644_473_600_000;

#[cfg(target_os = "linux")]
const MAX_PROC_STAT_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProcessProbe {
    Gone,
    Alive { started_at_ms: u64 },
    AliveUnknownStart,
    Unknown,
}

/// Inspects `state/agent-processes.json` and prunes proven-stale process markers.
pub(super) fn recover_agent_processes(
    profile: &Path,
    current_pid: u32,
    probe: &dyn Fn(u32) -> ProcessProbe,
) -> Result<(), &'static str> {
    let Some(original_bytes) = read_safe_bytes(
        profile,
        &["state", "agent-processes.json"],
        MAX_AGENT_PROCESSES_BYTES,
    )?
    else {
        return Ok(());
    };

    let raw: Value = serde_json::from_slice(&original_bytes).map_err(|_| ERR_HOST_START_FAILED)?;
    let obj = raw.as_object().ok_or(ERR_HOST_START_FAILED)?;
    let version = obj
        .get("version")
        .and_then(json_safe_nonneg_u64)
        .ok_or(ERR_HOST_START_FAILED)?;
    if version != AGENT_PROCESSES_VERSION {
        return Err(ERR_HOST_START_FAILED);
    }
    let list = obj
        .get("processes")
        .and_then(Value::as_array)
        .ok_or(ERR_HOST_START_FAILED)?;
    if list.len() > MAX_AGENT_PROCESSES {
        return Err(ERR_HOST_START_FAILED);
    }
    if list.is_empty() {
        return Ok(());
    }

    let mut kept: Vec<Value> = Vec::with_capacity(list.len());
    let mut changed = false;

    for entry in list {
        let Some(rec) = entry.as_object() else {
            changed = true;
            continue;
        };
        let Some(pid) = parse_valid_pid(rec.get("pid")) else {
            changed = true;
            continue;
        };
        let Some(started_at) = parse_finite_ms(rec.get("startedAt")) else {
            changed = true;
            continue;
        };

        // The newly launched broker process cannot be a leftover from a prior run.
        if pid == current_pid {
            changed = true;
            continue;
        }

        if is_entry_stale(probe(pid), started_at) {
            changed = true;
            continue;
        }

        kept.push(normalize_kept_entry(rec, pid, started_at));
    }

    if !changed {
        return Ok(());
    }

    let updated = json!({
        "version": AGENT_PROCESSES_VERSION,
        "processes": kept,
    });
    let encoded = serde_json::to_vec(&updated).map_err(|_| ERR_REQUEST_FAILED)?;
    write_state_file_checked(
        profile,
        "agent-processes.json",
        Some(&original_bytes),
        &encoded,
        MAX_AGENT_PROCESSES_BYTES,
    )
}

fn is_entry_stale(probe: ProcessProbe, recorded_started_at: u64) -> bool {
    match probe {
        ProcessProbe::Gone => true,
        ProcessProbe::Alive { started_at_ms } => {
            started_at_ms.abs_diff(recorded_started_at) > START_SLACK_MS
        }
        // Preserve active processes whose start time cannot be verified for retry.
        ProcessProbe::AliveUnknownStart | ProcessProbe::Unknown => false,
    }
}

fn normalize_kept_entry(rec: &Map<String, Value>, pid: u32, started_at: u64) -> Value {
    let mut out = Map::with_capacity(4);
    out.insert("pid".to_owned(), json!(pid));
    out.insert("startedAt".to_owned(), json!(started_at));
    if let Some(seen_at) = parse_finite_ms(rec.get("seenAt")) {
        out.insert("seenAt".to_owned(), json!(seen_at));
    }
    if let Some(pgid) = rec
        .get("pgid")
        .and_then(json_safe_nonneg_u64)
        .filter(|&v| v > 0 && v <= u64::from(i32::MAX as u32))
    {
        out.insert("pgid".to_owned(), json!(pgid));
    }
    Value::Object(out)
}

fn parse_valid_pid(value: Option<&Value>) -> Option<u32> {
    let pid = json_safe_nonneg_u64(value?)?;
    if pid <= 1 || pid > u64::from(u32::MAX) {
        return None;
    }
    Some(pid as u32)
}

fn parse_finite_ms(value: Option<&Value>) -> Option<u64> {
    let val = value?;
    if let Some(u) = val.as_u64() {
        return (u <= MAX_SAFE_INT as u64).then_some(u);
    }
    let f = val.as_f64()?;
    if !f.is_finite() || f < 0.0 || f > (MAX_SAFE_INT as f64) {
        return None;
    }
    Some(f.round() as u64)
}

fn json_safe_nonneg_u64(val: &Value) -> Option<u64> {
    if let Some(u) = val.as_u64() {
        return (u <= MAX_SAFE_INT as u64).then_some(u);
    }
    let f = val.as_f64()?;
    if !f.is_finite() || f < 0.0 || f.fract() != 0.0 || f > (MAX_SAFE_INT as f64) {
        return None;
    }
    Some(f as u64)
}

/// Probes a real OS process by PID without sending any terminating signal.
pub(super) fn probe_os_process(pid: u32) -> ProcessProbe {
    if pid <= 1 {
        return ProcessProbe::Gone;
    }

    #[cfg(windows)]
    {
        probe_windows_process(pid)
    }
    #[cfg(target_os = "linux")]
    {
        probe_linux_process(pid)
    }
    #[cfg(target_os = "macos")]
    {
        probe_macos_process(pid)
    }
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
    {
        probe_unix_kill_zero(pid)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        ProcessProbe::Unknown
    }
}

#[cfg(any(windows, test))]
pub(super) fn filetime_ticks_to_epoch_ms(ticks: u64) -> u64 {
    if ticks == 0 {
        return 0;
    }
    let ms = ticks.saturating_add(5_000) / 10_000;
    ms.saturating_sub(FILETIME_EPOCH_MS)
}

#[cfg(windows)]
fn probe_windows_process(pid: u32) -> ProcessProbe {
    use std::mem::zeroed;
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // PID 4 is the Windows System process and never an agent process.
    if pid == 4 {
        return ProcessProbe::Gone;
    }

    // SAFETY: Query-only OpenProcess; handle is always closed before returning.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return match std::io::Error::last_os_error().raw_os_error() {
            // ERROR_INVALID_PARAMETER (87): no process with this PID exists.
            Some(87) => ProcessProbe::Gone,
            // ERROR_ACCESS_DENIED (5): live process exists but cannot be queried.
            Some(5) => ProcessProbe::AliveUnknownStart,
            _ => ProcessProbe::Unknown,
        };
    }

    let mut exit_code: u32 = STILL_ACTIVE as u32;
    let still_active = unsafe { GetExitCodeProcess(handle, &mut exit_code) } != 0
        && exit_code == STILL_ACTIVE as u32;
    if !still_active {
        // SAFETY: Valid handle from OpenProcess.
        unsafe {
            let _ = CloseHandle(handle);
        }
        return ProcessProbe::Gone;
    }

    let mut creation: FILETIME = unsafe { zeroed() };
    let mut exit: FILETIME = unsafe { zeroed() };
    let mut kernel: FILETIME = unsafe { zeroed() };
    let mut user: FILETIME = unsafe { zeroed() };
    let times_ok =
        unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) } != 0;
    // SAFETY: Valid handle from OpenProcess.
    unsafe {
        let _ = CloseHandle(handle);
    }

    if !times_ok {
        return ProcessProbe::AliveUnknownStart;
    }
    let ticks = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
    let started_at_ms = filetime_ticks_to_epoch_ms(ticks);
    if started_at_ms == 0 {
        ProcessProbe::AliveUnknownStart
    } else {
        ProcessProbe::Alive { started_at_ms }
    }
}

#[cfg(unix)]
fn probe_unix_kill_zero(pid: u32) -> ProcessProbe {
    let Ok(raw_pid) = i32::try_from(pid) else {
        return ProcessProbe::Gone;
    };
    if raw_pid <= 1 {
        return ProcessProbe::Gone;
    }
    // SAFETY: Signal 0 only probes process existence without sending a signal.
    if unsafe { libc::kill(raw_pid, 0) } == 0 {
        return ProcessProbe::AliveUnknownStart;
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(libc::ESRCH) => ProcessProbe::Gone,
        Some(libc::EPERM) => ProcessProbe::AliveUnknownStart,
        _ => ProcessProbe::Unknown,
    }
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn is_dead_unix_state(state: &str) -> bool {
    matches!(
        state.trim().as_bytes().first().map(u8::to_ascii_uppercase),
        Some(b'Z' | b'X')
    )
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_linux_btime(proc_stat_text: &str) -> Option<u64> {
    for line in proc_stat_text.lines() {
        if let Some(rest) = line.strip_prefix("btime ") {
            return rest.trim().parse::<u64>().ok();
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_linux_proc_stat(
    text: &str,
    expected_pid: u32,
) -> Option<(String, Option<u64>)> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    if open == 0 || close <= open {
        return None;
    }
    let pid: u32 = text[..open].trim().parse().ok()?;
    if pid == 0 || pid != expected_pid {
        return None;
    }
    let after = text.get(close + 1..)?.trim_start();
    let mut fields = after.split_ascii_whitespace();
    let state = fields.next()?.to_owned();
    // Field 22 in proc(5) (`starttime`) is index 19 after `) `; index 0 was `state`.
    let start_ticks = fields.nth(18).and_then(|raw| raw.parse::<u64>().ok());
    Some((state, start_ticks))
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn linux_start_time_ms(btime_secs: u64, start_ticks: u64, clk_tck: u64) -> u64 {
    if btime_secs == 0 || clk_tck == 0 {
        return 0;
    }
    let boot_ms = u128::from(btime_secs).saturating_mul(1_000);
    let offset_ms = u128::from(start_ticks).saturating_mul(1_000) / u128::from(clk_tck);
    u64::try_from(boot_ms.saturating_add(offset_ms)).unwrap_or(0)
}

#[cfg(target_os = "linux")]
fn probe_linux_process(pid: u32) -> ProcessProbe {
    use std::fs::File;
    use std::io::{ErrorKind, Read};

    let stat_path = format!("/proc/{pid}/stat");
    let file = match File::open(&stat_path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            if Path::new("/proc/stat").exists() {
                return ProcessProbe::Gone;
            }
            return probe_unix_kill_zero(pid);
        }
        Err(err) if err.kind() == ErrorKind::PermissionDenied => {
            return ProcessProbe::AliveUnknownStart;
        }
        Err(_) => return ProcessProbe::Unknown,
    };

    let mut bytes = Vec::new();
    if file
        .take(MAX_PROC_STAT_BYTES as u64)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return probe_unix_kill_zero(pid);
    }
    let text = String::from_utf8_lossy(&bytes);
    let Some((state, start_ticks)) = parse_linux_proc_stat(&text, pid) else {
        return probe_unix_kill_zero(pid);
    };
    if is_dead_unix_state(&state) {
        return ProcessProbe::Gone;
    }
    let Some(ticks) = start_ticks else {
        return ProcessProbe::AliveUnknownStart;
    };

    let mut proc_stat = Vec::new();
    let btime = File::open("/proc/stat")
        .ok()
        .and_then(|f| {
            f.take(MAX_PROC_STAT_BYTES as u64)
                .read_to_end(&mut proc_stat)
                .ok()?;
            parse_linux_btime(&String::from_utf8_lossy(&proc_stat))
        })
        .unwrap_or(0);
    let raw_tck = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let clk_tck = if raw_tck > 0 { raw_tck as u64 } else { 100 };
    let started_at_ms = linux_start_time_ms(btime, ticks, clk_tck);
    if started_at_ms == 0 {
        ProcessProbe::AliveUnknownStart
    } else {
        ProcessProbe::Alive { started_at_ms }
    }
}

#[cfg(target_os = "macos")]
fn probe_macos_process(pid: u32) -> ProcessProbe {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};

    let Ok(raw_pid) = i32::try_from(pid) else {
        return ProcessProbe::Gone;
    };
    if raw_pid <= 1 {
        return ProcessProbe::Gone;
    }

    let mut info: libc::proc_bsdinfo = unsafe { zeroed() };
    let expected = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: Read-only proc_pidinfo query into stack-allocated proc_bsdinfo.
    let rc = unsafe {
        libc::proc_pidinfo(
            raw_pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast::<c_void>(),
            expected,
        )
    };
    if rc != expected {
        return probe_unix_kill_zero(pid);
    }
    // SZOMB (5) indicates a zombie process that has already exited.
    if info.pbi_status == 5 {
        return ProcessProbe::Gone;
    }
    let started_at_ms = (info.pbi_start_tvsec as u64)
        .saturating_mul(1_000)
        .saturating_add((info.pbi_start_tvusec as u64) / 1_000);
    if started_at_ms == 0 {
        ProcessProbe::AliveUnknownStart
    } else {
        ProcessProbe::Alive { started_at_ms }
    }
}
