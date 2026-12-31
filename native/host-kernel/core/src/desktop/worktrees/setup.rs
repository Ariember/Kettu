//! Local worktree setup command supervisor, process-tree cancellation, and bounded
//! streaming setup log buffer.
//!
//! Mirrors `src/agent-host/worktrees/manager.ts`, `src/agent-host/worktrees/setup.ts`,
//! and `native/host-kernel/src/worktrees/setup.rs` using pure `std::thread` / `std::process`
//! (no Tokio dependency) so `Worktrees::service` executes `retrySetup`, `skipSetup`, and live
//! `setupLog` locally without spawning Node.js.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::copy::copy_local_files;
use super::paths::{HOST_IS_WINDOWS, path_key, utf16_len};
use super::sanitize::last_lines;
use super::state::{ProjectWorktreeSettings, StoredWorktree, update_worktree_sessions};

const MAX_LOG_U16: usize = 256 * 1024;
const MAX_SETUP_LOG_ENTRIES: usize = 64;
const TAIL_LIMIT_BYTES: usize = 64 * 1024;
const TAIL_LINES: usize = 12;
#[cfg(unix)]
const STOP_GRACE: Duration = Duration::from_millis(3_000);
#[cfg(windows)]
const JOB_EXIT_WAIT: Duration = Duration::from_secs(5);
#[cfg(windows)]
const JOB_POLL_INTERVAL: Duration = Duration::from_millis(50);
const DRAIN_GRACE: Duration = Duration::from_millis(1_000);
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const READ_CHUNK_BYTES: usize = 8 * 1024;

type SetupChangedCallback = Arc<dyn Fn(String) + Send + Sync>;

#[derive(Debug, Clone)]
pub(super) struct SetupFailure {
    pub(super) stage: &'static str,
    pub(super) exit_code: Option<i32>,
    pub(super) message: String,
}

#[derive(Debug, Clone)]
pub(super) enum SetupStatus {
    Running,
    Ready,
    Failed(SetupFailure),
}

struct SetupLogEntry {
    log: String,
    log_u16: usize,
    written: u32,
}

impl SetupLogEntry {
    fn new() -> Self {
        Self {
            log: String::new(),
            log_u16: 0,
            written: 0,
        }
    }

    fn append(&mut self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        let chunk_u16 = utf16_len(chunk);
        self.written = self
            .written
            .saturating_add(chunk_u16.min(u32::MAX as usize) as u32);
        self.log.push_str(chunk);
        self.log_u16 += chunk_u16;
        if self.log_u16 > MAX_LOG_U16 {
            let excess = self.log_u16 - MAX_LOG_U16;
            let mut dropped = 0usize;
            let mut cut_byte = 0usize;
            for (byte_idx, ch) in self.log.char_indices() {
                if dropped >= excess {
                    cut_byte = byte_idx;
                    break;
                }
                dropped += ch.len_utf16();
                cut_byte = byte_idx + ch.len_utf8();
            }
            self.log.drain(..cut_byte);
            self.log_u16 = self.log_u16.saturating_sub(dropped);
        }
    }
}

struct SetupRunEntry {
    run_id: u64,
    status: SetupStatus,
    in_flight: bool,
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

struct SetupShared {
    runs: HashMap<String, SetupRunEntry>,
    logs: HashMap<String, SetupLogEntry>,
    log_order: VecDeque<String>,
    on_changed: Option<SetupChangedCallback>,
}

impl SetupShared {
    fn new() -> Self {
        Self {
            runs: HashMap::new(),
            logs: HashMap::new(),
            log_order: VecDeque::new(),
            on_changed: None,
        }
    }

    fn reset_log(&mut self, key: &str) {
        self.logs.insert(key.to_owned(), SetupLogEntry::new());
        if let Some(pos) = self.log_order.iter().position(|k| k == key) {
            self.log_order.remove(pos);
        }
        self.log_order.push_back(key.to_owned());
        self.trim_logs();
    }

    fn append_log(&mut self, key: &str, run_id: u64, chunk: &str) {
        if !self.runs.get(key).is_some_and(|r| r.run_id == run_id) {
            return;
        }
        let entry = self
            .logs
            .entry(key.to_owned())
            .or_insert_with(SetupLogEntry::new);
        entry.append(chunk);
    }

    fn trim_logs(&mut self) {
        while self.logs.len() > MAX_SETUP_LOG_ENTRIES {
            let evict_idx = self.log_order.iter().position(|k| {
                !self
                    .runs
                    .get(k)
                    .is_some_and(|r| matches!(r.status, SetupStatus::Running))
            });
            let Some(idx) = evict_idx else {
                break;
            };
            if let Some(key) = self.log_order.remove(idx) {
                self.logs.remove(&key);
            }
        }
    }
}

pub(super) struct SetupManager {
    shared: Arc<(Mutex<SetupShared>, Condvar)>,
    next_run_id: AtomicU64,
    #[cfg(test)]
    test_timeout: Option<Duration>,
}

impl Default for SetupManager {
    fn default() -> Self {
        Self {
            shared: Arc::new((Mutex::new(SetupShared::new()), Condvar::new())),
            next_run_id: AtomicU64::new(1),
            #[cfg(test)]
            test_timeout: None,
        }
    }
}

impl SetupManager {
    fn lock_shared(&self) -> MutexGuard<'_, SetupShared> {
        self.shared.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn set_on_changed(&mut self, callback: impl Fn(String) + Send + Sync + 'static) {
        let mut guard = self.lock_shared();
        guard.on_changed = Some(Arc::new(callback));
    }

    #[cfg(test)]
    pub(super) fn set_test_timeout(&mut self, timeout: Duration) {
        self.test_timeout = Some(timeout);
    }

    pub(super) fn status(&self, worktree_path: &str) -> Option<SetupStatus> {
        let key = path_key(worktree_path, HOST_IS_WINDOWS);
        let guard = self.lock_shared();
        guard.runs.get(&key).map(|entry| entry.status.clone())
    }

    pub(super) fn is_running(&self, worktree_path: &str) -> bool {
        matches!(self.status(worktree_path), Some(SetupStatus::Running))
    }

    pub(super) fn has_active(&self) -> bool {
        let guard = self.lock_shared();
        guard
            .runs
            .values()
            .any(|entry| matches!(entry.status, SetupStatus::Running))
    }

    pub(super) fn read_log(&self, worktree_path: &str) -> Option<(String, u32)> {
        let key = path_key(worktree_path, HOST_IS_WINDOWS);
        let guard = self.lock_shared();
        guard
            .logs
            .get(&key)
            .map(|entry| (entry.log.clone(), entry.written))
    }

    pub(super) fn clear_log(&self, worktree_path: &str) {
        let key = path_key(worktree_path, HOST_IS_WINDOWS);
        let mut guard = self.lock_shared();
        guard.logs.remove(&key);
        if let Some(pos) = guard.log_order.iter().position(|k| k == &key) {
            guard.log_order.remove(pos);
        }
    }

    pub(super) fn clear_status(&self, worktree_path: &str) {
        self.stop_and_wait(worktree_path);
        let key = path_key(worktree_path, HOST_IS_WINDOWS);
        let mut guard = self.lock_shared();
        if guard.runs.get(&key).is_some_and(|e| !e.in_flight) {
            guard.runs.remove(&key);
        }
    }

    /// Cancels any running setup for `worktree_path` and waits for its supervisor thread
    /// (and process tree) to exit cleanly. Never holds the mutex across `join()`.
    pub(super) fn stop_and_wait(&self, worktree_path: &str) {
        let key = path_key(worktree_path, HOST_IS_WINDOWS);
        let (target_run_id, handle) = {
            let mut guard = self.lock_shared();
            if let Some(entry) = guard.runs.get_mut(&key) {
                entry.cancel.store(true, Ordering::Release);
                (Some(entry.run_id), entry.handle.take())
            } else {
                (None, None)
            }
        };
        if let Some(h) = handle {
            let _ = h.join();
        }
        if let Some(run_id) = target_run_id {
            let (lock, cvar) = &*self.shared;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            while guard
                .runs
                .get(&key)
                .is_some_and(|e| e.run_id == run_id && e.in_flight)
            {
                guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    /// Joins all active setup supervisor threads cleanly WITHOUT cancelling them.
    /// Never holds the mutex across `join()`.
    pub(super) fn wait_for_idle(&self) -> Result<(), &'static str> {
        let mut join_err = false;
        loop {
            let handles: Vec<JoinHandle<()>> = {
                let (lock, cvar) = &*self.shared;
                let mut guard = lock.lock().map_err(|_| "request_failed")?;
                loop {
                    let mut out = Vec::new();
                    let mut any_in_flight = false;
                    for entry in guard.runs.values_mut() {
                        if let Some(h) = entry.handle.take() {
                            out.push(h);
                        }
                        if entry.in_flight {
                            any_in_flight = true;
                        }
                    }
                    if !out.is_empty() {
                        break out;
                    }
                    if !any_in_flight {
                        return if join_err {
                            Err("request_failed")
                        } else {
                            Ok(())
                        };
                    }
                    guard = cvar.wait(guard).map_err(|_| "request_failed")?;
                }
            };
            for h in handles {
                if h.join().is_err() {
                    join_err = true;
                }
            }
        }
    }

    /// Cancels and joins all active setup supervisor threads (used on `Drop`).
    pub(super) fn stop_all(&self) {
        loop {
            let handles: Vec<JoinHandle<()>> = {
                let (lock, cvar) = &*self.shared;
                let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    let mut out = Vec::new();
                    let mut any_in_flight = false;
                    for entry in guard.runs.values_mut() {
                        entry.cancel.store(true, Ordering::Release);
                        if let Some(h) = entry.handle.take() {
                            out.push(h);
                        }
                        if entry.in_flight {
                            any_in_flight = true;
                        }
                    }
                    if !out.is_empty() {
                        break out;
                    }
                    if !any_in_flight {
                        return;
                    }
                    guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
            };
            for h in handles {
                let _ = h.join();
            }
        }
    }

    /// Waits for a running setup on `worktree_path` to finish (used in tests and synchronous callers).
    #[cfg(test)]
    pub(super) fn wait_for_completion(
        &self,
        worktree_path: &str,
        max_wait: Duration,
    ) -> Option<SetupStatus> {
        let deadline = Instant::now() + max_wait;
        loop {
            let st = self.status(worktree_path);
            if !matches!(st, Some(SetupStatus::Running)) {
                return st;
            }
            if Instant::now() >= deadline {
                return st;
            }
            thread::sleep(Duration::from_millis(15));
        }
    }

    /// Executes local file copy synchronously, then either finishes immediately (when no setup
    /// command is configured) or spawns a supervised background setup command.
    ///
    /// Returns `Ok(true)` if preparation completed immediately to `"ready"`, `Ok(false)` if
    /// setup is now `"setup"` (running) or `"setup-failed"` (copy failed).
    pub(super) fn start_prepare(
        &self,
        profile: &Path,
        project_path: &str,
        worktree: &StoredWorktree,
        settings: &ProjectWorktreeSettings,
    ) -> Result<bool, &'static str> {
        let key = path_key(&worktree.path, HOST_IS_WINDOWS);
        let old_handle = {
            let mut guard = self.lock_shared();
            if let Some(entry) = guard.runs.get_mut(&key) {
                if matches!(entry.status, SetupStatus::Running) || entry.in_flight {
                    return Ok(false);
                }
                entry.handle.take()
            } else {
                None
            }
        };
        if let Some(h) = old_handle {
            let _ = h.join();
        }

        // Step 1: Copy `.worktreeinclude` and project `settings.copy` files.
        let copy_targets: Vec<(&str, &str)> = if !worktree.repositories.is_empty() {
            worktree
                .repositories
                .iter()
                .map(|r| (r.repo.as_str(), r.path.as_str()))
                .collect()
        } else {
            vec![(
                project_path,
                worktree.cwd.as_deref().unwrap_or(&worktree.path),
            )]
        };
        for (src, dst) in copy_targets {
            if let Err(msg) = copy_local_files(src, dst, &settings.copy, HOST_IS_WINDOWS) {
                if !worktree.pending {
                    let _ = set_pending_with_retry(profile, &worktree.path);
                }
                let run_id = self.next_run_id.fetch_add(1, Ordering::Relaxed);
                let cb = {
                    let mut guard = self.lock_shared();
                    guard.runs.insert(
                        key,
                        SetupRunEntry {
                            run_id,
                            status: SetupStatus::Failed(SetupFailure {
                                stage: "copy",
                                exit_code: None,
                                message: msg,
                            }),
                            in_flight: false,
                            cancel: Arc::new(AtomicBool::new(false)),
                            handle: None,
                        },
                    );
                    guard.on_changed.clone()
                };
                if let Some(callback) = cb {
                    callback(worktree.path.clone());
                }
                return Ok(false);
            }
        }

        // Step 2: If no setup command is configured, clear `pending` and finish immediately.
        let Some(raw_command) = settings.setup.as_deref() else {
            let next_status = match clear_pending_with_retry(profile, &worktree.path, None) {
                Ok(_) => SetupStatus::Ready,
                Err(_) => SetupStatus::Failed(SetupFailure {
                    stage: "setup",
                    exit_code: None,
                    message: "Setup finished but session state could not be updated".to_owned(),
                }),
            };
            let ready = matches!(next_status, SetupStatus::Ready);
            let run_id = self.next_run_id.fetch_add(1, Ordering::Relaxed);
            let cb = {
                let mut guard = self.lock_shared();
                guard.runs.insert(
                    key,
                    SetupRunEntry {
                        run_id,
                        status: next_status,
                        in_flight: false,
                        cancel: Arc::new(AtomicBool::new(false)),
                        handle: None,
                    },
                );
                guard.on_changed.clone()
            };
            if let Some(callback) = cb {
                callback(worktree.path.clone());
            }
            return Ok(ready);
        };

        let command = raw_command.trim();
        if command.is_empty() || command.contains('\0') {
            let run_id = self.next_run_id.fetch_add(1, Ordering::Relaxed);
            let cb = {
                let mut guard = self.lock_shared();
                guard.runs.insert(
                    key,
                    SetupRunEntry {
                        run_id,
                        status: SetupStatus::Failed(SetupFailure {
                            stage: "setup",
                            exit_code: None,
                            message: "Invalid configured setup command".to_owned(),
                        }),
                        in_flight: false,
                        cancel: Arc::new(AtomicBool::new(false)),
                        handle: None,
                    },
                );
                guard.on_changed.clone()
            };
            if let Some(callback) = cb {
                callback(worktree.path.clone());
            }
            return Ok(false);
        }

        // Step 3: Initialize log buffer and spawn background supervisor thread.
        let run_id = self.next_run_id.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let is_task_folder = !worktree.repositories.is_empty();
        let setup_cwd = if is_task_folder {
            worktree.path.clone()
        } else {
            worktree
                .cwd
                .clone()
                .unwrap_or_else(|| worktree.path.clone())
        };
        let repo_paths: Vec<String> = if is_task_folder {
            worktree
                .repositories
                .iter()
                .map(|r| r.path.clone())
                .collect()
        } else {
            vec![worktree.path.clone()]
        };

        let timeout = {
            #[cfg(test)]
            {
                self.test_timeout.unwrap_or_else(|| {
                    Duration::from_secs(settings.setup_minutes.clamp(1, 60) * 60)
                })
            }
            #[cfg(not(test))]
            {
                Duration::from_secs(settings.setup_minutes.clamp(1, 60) * 60)
            }
        };

        let ctx = SpawnContext {
            profile: profile.to_path_buf(),
            worktree_path: worktree.path.clone(),
            key: key.clone(),
            run_id,
            command: command.to_owned(),
            cwd: setup_cwd,
            project_path: project_path.to_owned(),
            branch: worktree.branch.clone(),
            repositories: repo_paths,
            timeout,
            cancel: Arc::clone(&cancel),
            shared: Arc::clone(&self.shared),
        };

        {
            let mut guard = self.lock_shared();
            if guard
                .runs
                .get(&key)
                .is_some_and(|e| matches!(e.status, SetupStatus::Running) || e.in_flight)
            {
                return Ok(false);
            }
            guard.reset_log(&key);
            guard.runs.insert(
                key.clone(),
                SetupRunEntry {
                    run_id,
                    status: SetupStatus::Running,
                    in_flight: true,
                    cancel: Arc::clone(&cancel),
                    handle: None,
                },
            );
        }

        let spawned = thread::Builder::new()
            .name("kettu-wt-setup".into())
            .spawn(move || run_setup_supervisor(ctx));

        match spawned {
            Ok(handle) => {
                let orphan = {
                    let mut guard = self.lock_shared();
                    if let Some(entry) = guard.runs.get_mut(&key)
                        && entry.run_id == run_id
                    {
                        entry.handle = Some(handle);
                        None
                    } else {
                        Some(handle)
                    }
                };
                if let Some(h) = orphan {
                    let _ = h.join();
                }
                Ok(false)
            }
            Err(err) => {
                let cb = {
                    let (lock, cvar) = &*self.shared;
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    let next_cb = if let Some(entry) = guard.runs.get_mut(&key)
                        && entry.run_id == run_id
                    {
                        entry.in_flight = false;
                        entry.status = SetupStatus::Failed(SetupFailure {
                            stage: "setup",
                            exit_code: None,
                            message: format!("Failed to start setup thread: {err}"),
                        });
                        guard.on_changed.clone()
                    } else {
                        None
                    };
                    cvar.notify_all();
                    next_cb
                };
                if let Some(callback) = cb {
                    callback(worktree.path.clone());
                }
                Ok(false)
            }
        }
    }
}

struct SpawnContext {
    profile: PathBuf,
    worktree_path: String,
    key: String,
    run_id: u64,
    command: String,
    cwd: String,
    project_path: String,
    branch: String,
    repositories: Vec<String>,
    timeout: Duration,
    cancel: Arc<AtomicBool>,
    shared: Arc<(Mutex<SetupShared>, Condvar)>,
}

struct SupervisorDoneGuard {
    shared: Arc<(Mutex<SetupShared>, Condvar)>,
    key: String,
    run_id: u64,
    cancel: Arc<AtomicBool>,
}

impl Drop for SupervisorDoneGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.runs.get_mut(&self.key)
            && entry.run_id == self.run_id
        {
            entry.in_flight = false;
            if matches!(entry.status, SetupStatus::Running) {
                if self.cancel.load(Ordering::Acquire) {
                    guard.runs.remove(&self.key);
                } else {
                    entry.status = SetupStatus::Failed(SetupFailure {
                        stage: "setup",
                        exit_code: None,
                        message: "Setup supervisor exited unexpectedly".to_owned(),
                    });
                }
            }
        }
        cvar.notify_all();
    }
}

// ---------------------------------------------------------------------------
// Process-tree supervision (Windows Job Object / Unix process group)
// ---------------------------------------------------------------------------

#[cfg(windows)]
struct SetupWindowsJob {
    handle: std::os::windows::io::OwnedHandle,
}

#[cfg(windows)]
impl SetupWindowsJob {
    /// Creates a Windows Job Object WITHOUT `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
    /// Normal exits preserve intentionally started background processes while cancellation
    /// or timeout calls `terminate()` to stop the entire process tree atomically.
    fn for_child(child: &mut Child) -> io::Result<(Option<Self>, Option<ExitStatus>)> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use std::ptr::null;
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};

        let raw = unsafe { CreateJobObjectW(null(), null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        let assigned =
            unsafe { AssignProcessToJobObject(handle.as_raw_handle(), child.as_raw_handle()) };
        if assigned != 0 {
            return Ok((Some(Self { handle }), None));
        }
        let err = io::Error::last_os_error();
        if let Some(status) = child.try_wait()? {
            return Ok((None, Some(status)));
        }
        Err(err)
    }

    fn has_members(&self) -> io::Result<bool> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
            QueryInformationJobObject,
        };
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let ok = unsafe {
            QueryInformationJobObject(
                self.handle.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                std::mem::size_of_val(&info) as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.ActiveProcesses > 0)
    }

    fn terminate(&self) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;

        let ok = unsafe { TerminateJobObject(self.handle.as_raw_handle(), 1) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

fn build_shell_command(ctx: &SpawnContext) -> Command {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let comspec = std::env::var("ComSpec")
            .or_else(|_| std::env::var("COMSPEC"))
            .ok()
            .filter(|s| !s.trim().is_empty() && !s.contains(['\0', '\r', '\n']))
            .unwrap_or_else(|| "cmd.exe".to_owned());
        let mut c = Command::new(comspec);
        c.raw_arg("/d")
            .raw_arg("/s")
            .raw_arg("/c")
            .raw_arg(format!("\"{}\"", ctx.command));
        c.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        c
    };

    #[cfg(not(windows))]
    let mut cmd = {
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.trim().is_empty() && !s.contains(['\0', '\r', '\n']))
            .unwrap_or_else(|| "/bin/sh".to_owned());
        let base = Path::new(&shell)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("sh");
        let mut c = Command::new(&shell);
        if base == "csh" || base == "tcsh" {
            c.args(["-c", &ctx.command]);
        } else {
            c.args(["-l", "-c", &ctx.command]);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            c.process_group(0);
        }
        c
    };

    cmd.current_dir(&ctx.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("KETTU_PROJECT_PATH", &ctx.project_path)
        .env("KETTU_WORKTREE_PATH", &ctx.cwd)
        .env("KETTU_WORKTREE_ROOT", &ctx.cwd)
        .env("KETTU_WORKTREE_BRANCH", &ctx.branch)
        .env("KETTU_WORKTREE_REPOSITORIES", ctx.repositories.join("\n"));

    // Enable `core.longpaths=true` on Windows via GIT_CONFIG_* env vars (matching withLongPaths).
    #[cfg(windows)]
    {
        let existing_count: usize = std::env::var("GIT_CONFIG_COUNT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        cmd.env("GIT_CONFIG_COUNT", (existing_count + 1).to_string())
            .env(format!("GIT_CONFIG_KEY_{existing_count}"), "core.longpaths")
            .env(format!("GIT_CONFIG_VALUE_{existing_count}"), "true");
    }

    cmd
}

struct TailBuffer {
    bytes: VecDeque<u8>,
    limit: usize,
}

impl TailBuffer {
    fn new(limit: usize) -> Self {
        Self {
            bytes: VecDeque::new(),
            limit,
        }
    }

    fn push(&mut self, data: &[u8]) {
        if self.limit == 0 || data.is_empty() {
            return;
        }
        if data.len() >= self.limit {
            self.bytes.clear();
            self.bytes.extend(&data[data.len() - self.limit..]);
            return;
        }
        let overflow = self
            .bytes
            .len()
            .saturating_add(data.len())
            .saturating_sub(self.limit);
        if overflow > 0 {
            self.bytes.drain(..overflow);
        }
        self.bytes.extend(data);
    }

    fn into_string(self) -> String {
        let vec: Vec<u8> = self.bytes.into_iter().collect();
        String::from_utf8_lossy(&vec).into_owned()
    }
}

fn spawn_pipe_reader<R: Read + Send + 'static>(
    mut reader: R,
    key: String,
    run_id: u64,
    shared: Arc<(Mutex<SetupShared>, Condvar)>,
    tail: Arc<Mutex<TailBuffer>>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = [0u8; READ_CHUNK_BYTES];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let slice = &buf[..n];
                    {
                        let mut tg = tail.lock().unwrap_or_else(|e| e.into_inner());
                        tg.push(slice);
                    }
                    let text = String::from_utf8_lossy(slice);
                    if !text.is_empty() {
                        let mut sg = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                        sg.append_log(&key, run_id, &text);
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    })
}

#[cfg(unix)]
fn is_process_group_alive(pgid: i32) -> bool {
    unsafe { libc::kill(-pgid, 0) == 0 }
}

fn terminate_process_tree(
    child: &mut Child,
    reaped: bool,
    #[cfg(windows)] job: Option<&SetupWindowsJob>,
) {
    #[cfg(windows)]
    {
        let job_killed = job.is_some_and(|j| j.terminate().is_ok());
        if !job_killed && !reaped {
            let _ = child.kill();
        }
        if !reaped {
            let _ = child.wait();
        }
        // TerminateJobObject is asynchronous; wait until job descendants exit and release handles.
        if let Some(j) = job
            && job_killed
        {
            let deadline = Instant::now() + JOB_EXIT_WAIT;
            while Instant::now() < deadline && j.has_members().unwrap_or(true) {
                thread::sleep(JOB_POLL_INTERVAL);
            }
        }
    }
    #[cfg(unix)]
    {
        let pid = child.id();
        let pgid = i32::try_from(pid).ok().filter(|&id| id > 0);
        let grace_deadline = Instant::now() + STOP_GRACE;
        if let Some(pgid) = pgid {
            unsafe {
                let _ = libc::kill(-pgid, libc::SIGTERM);
                let _ = libc::kill(pgid, libc::SIGTERM);
            }
        }
        let mut child_reaped = reaped;
        while Instant::now() < grace_deadline {
            if !child_reaped && let Ok(Some(_)) = child.try_wait() {
                child_reaped = true;
            }
            if child_reaped && pgid.is_none_or(|id| !is_process_group_alive(id)) {
                return;
            }
            thread::sleep(POLL_INTERVAL);
        }
        if let Some(pgid) = pgid {
            unsafe {
                let _ = libc::kill(-pgid, libc::SIGKILL);
                let _ = libc::kill(pgid, libc::SIGKILL);
            }
        }
        if !child_reaped {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        if !reaped {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn run_setup_supervisor(ctx: SpawnContext) {
    let _done_guard = SupervisorDoneGuard {
        shared: Arc::clone(&ctx.shared),
        key: ctx.key.clone(),
        run_id: ctx.run_id,
        cancel: Arc::clone(&ctx.cancel),
    };

    if ctx.cancel.load(Ordering::Acquire) {
        return;
    }
    let mut cmd = build_shell_command(&ctx);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            finish_setup_status(
                &ctx,
                SetupStatus::Failed(SetupFailure {
                    stage: "setup",
                    exit_code: None,
                    message: format!("Failed to start setup command: {err}"),
                }),
            );
            return;
        }
    };

    #[cfg(windows)]
    let (job, early_status) = match SetupWindowsJob::for_child(&mut child) {
        Ok(pair) => pair,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            finish_setup_status(
                &ctx,
                SetupStatus::Failed(SetupFailure {
                    stage: "setup",
                    exit_code: None,
                    message: "Cannot supervise setup command".to_owned(),
                }),
            );
            return;
        }
    };
    #[cfg(not(windows))]
    let early_status: Option<ExitStatus> = None;

    let tail = Arc::new(Mutex::new(TailBuffer::new(TAIL_LIMIT_BYTES)));
    let out_reader = child.stdout.take().map(|stdout| {
        spawn_pipe_reader(
            stdout,
            ctx.key.clone(),
            ctx.run_id,
            Arc::clone(&ctx.shared),
            Arc::clone(&tail),
        )
    });
    let err_reader = child.stderr.take().map(|stderr| {
        spawn_pipe_reader(
            stderr,
            ctx.key.clone(),
            ctx.run_id,
            Arc::clone(&ctx.shared),
            Arc::clone(&tail),
        )
    });

    let deadline = Instant::now() + ctx.timeout;
    let mut exit_status: Option<ExitStatus> = early_status;
    let mut timed_out = false;
    let mut cancelled = false;

    if exit_status.is_none() {
        loop {
            if ctx.cancel.load(Ordering::Acquire) {
                cancelled = true;
                break;
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    exit_status = Some(status);
                    break;
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        timed_out = true;
                        break;
                    }
                    thread::sleep(POLL_INTERVAL);
                }
                Err(_) => {
                    break;
                }
            }
        }
    }

    if cancelled || timed_out {
        #[cfg(windows)]
        terminate_process_tree(&mut child, exit_status.is_some(), job.as_ref());
        #[cfg(not(windows))]
        terminate_process_tree(&mut child, exit_status.is_some());
    }

    // Drain stdout/stderr readers briefly after exit or termination.
    let drain_deadline = Instant::now() + DRAIN_GRACE;
    for reader in [out_reader, err_reader].into_iter().flatten() {
        while !reader.is_finished() && Instant::now() < drain_deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if reader.is_finished() {
            let _ = reader.join();
        }
    }

    if cancelled || ctx.cancel.load(Ordering::Acquire) {
        // Whoever cancelled (`skipSetup`, `remove`, `stop_setup`, or `Drop`) owns the next state.
        return;
    }

    let exit_code = exit_status.and_then(|s| s.code());
    if !timed_out && exit_code == Some(0) {
        match clear_pending_with_retry(&ctx.profile, &ctx.worktree_path, Some(&ctx.cancel)) {
            Ok(true) => {
                finish_setup_status(&ctx, SetupStatus::Ready);
            }
            Ok(false) => {
                // Cancelled before persistence completed.
            }
            Err(_) => {
                // If sessions.json was removed or conflicted, do not falsely claim Ready.
                finish_setup_status(
                    &ctx,
                    SetupStatus::Failed(SetupFailure {
                        stage: "setup",
                        exit_code,
                        message: "Setup finished but session state could not be updated".to_owned(),
                    }),
                );
            }
        }
        return;
    }

    let raw_tail = {
        let mut guard = tail.lock().unwrap_or_else(|e| e.into_inner());
        let owned = std::mem::replace(&mut *guard, TailBuffer::new(0));
        owned.into_string()
    };
    let msg = if raw_tail.trim().is_empty() && timed_out {
        format!(
            "Setup command timed out after {} minutes",
            (ctx.timeout.as_secs() / 60).max(1)
        )
    } else {
        last_lines(&raw_tail, TAIL_LINES)
    };
    finish_setup_status(
        &ctx,
        SetupStatus::Failed(SetupFailure {
            stage: "setup",
            exit_code: if timed_out { None } else { exit_code },
            message: msg,
        }),
    );
}

fn finish_setup_status(ctx: &SpawnContext, next: SetupStatus) {
    let cb = {
        let (lock, cvar) = &*ctx.shared;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if ctx.cancel.load(Ordering::Acquire) {
            None
        } else if let Some(entry) = guard.runs.get_mut(&ctx.key)
            && entry.run_id == ctx.run_id
        {
            entry.status = next;
            cvar.notify_all();
            guard.on_changed.clone()
        } else {
            None
        }
    };
    if let Some(callback) = cb {
        callback(ctx.worktree_path.clone());
    }
}

fn clear_pending_with_retry(
    profile: &Path,
    worktree_path: &str,
    cancel: Option<&AtomicBool>,
) -> Result<bool, &'static str> {
    for attempt in 0..2 {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Ok(false);
        }
        match update_worktree_sessions(profile, worktree_path, HOST_IS_WINDOWS, cancel, |wt| {
            wt.remove("pending");
            Ok(())
        }) {
            Ok(_) => return Ok(true),
            Err("cancelled") => return Ok(false),
            Err("conflict") if attempt == 0 => {
                thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(err) => return Err(err),
        }
    }
    Err("conflict")
}

fn set_pending_with_retry(profile: &Path, worktree_path: &str) -> Result<(), &'static str> {
    for attempt in 0..2 {
        match update_worktree_sessions(profile, worktree_path, HOST_IS_WINDOWS, None, |wt| {
            wt.insert("pending".to_owned(), Value::Bool(true));
            Ok(())
        }) {
            Ok(_) => return Ok(()),
            Err("conflict") if attempt == 0 => {
                thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(err) => return Err(err),
        }
    }
    Err("conflict")
}
