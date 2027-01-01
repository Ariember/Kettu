//! Real POSIX PTY sessions for Linux and macOS using `libc`.

use std::collections::BTreeMap;
use std::ffi::{CString, c_char};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::{
    INPUT_SLOTS, IO_TIMEOUT, OUTPUT_CHUNK, OUTPUT_SLOTS, POLL, PtyEvent, PtySize, pack_size,
    send_exit, unpack_size_pair, validate_cwd, validate_env,
};

const SIGTERM_GRACE: Duration = Duration::from_millis(200);
const FG_REFRESH_INTERVAL: Duration = Duration::from_millis(200);
const FALLBACK_MAX_FD: libc::rlim_t = 65_536;

pub struct PtySession {
    pid: u32,
    pts_name: Option<String>,
    input: SyncSender<Box<[u8]>>,
    shared: Arc<Shared>,
}

struct Shared {
    stopped: AtomicBool,
    cancel_io: AtomicBool,
    size: AtomicU32,
    wake_write: OwnedFd,
    foreground_job: AtomicBool,
    foreground_process: Mutex<Option<String>>,
}

impl Shared {
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.wake();
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn wake(&self) {
        let byte = [1u8];
        unsafe {
            let _ = libc::write(self.wake_write.as_raw_fd(), byte.as_ptr().cast(), 1);
        }
    }

    fn set_foreground_process(&self, next: Option<String>) {
        if let Ok(mut guard) = self.foreground_process.lock()
            && *guard != next
        {
            *guard = next;
        }
    }

    fn clear_foreground_process(&self) {
        self.set_foreground_process(None);
    }
}

impl PtySession {
    /// Spawns a real POSIX PTY session with session/process-group cleanup.
    ///
    /// Uses only the caller-provided `env` (never inherits host `environ` or host `PATH`)
    /// and fails without fallback if `cwd` is invalid or missing.
    pub fn spawn(
        file: String,
        args: Vec<String>,
        cwd: PathBuf,
        env: BTreeMap<String, String>,
        size: PtySize,
    ) -> io::Result<(Self, Receiver<PtyEvent>)> {
        if file.is_empty() || file.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid executable path",
            ));
        }
        for arg in &args {
            if arg.contains('\0') {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "command argument contains a NUL character",
                ));
            }
        }
        validate_env(&env)?;
        let cwd_path = validate_cwd(&cwd)?;
        let cwd_cstr = CString::new(cwd_path.as_os_str().as_bytes()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "working directory contains a NUL character",
            )
        })?;
        let program_cstr = resolve_program(&file, &cwd_path, &env)?;

        let mut argv_cstrings = Vec::with_capacity(args.len() + 1);
        argv_cstrings.push(CString::new(file.as_bytes()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "executable path contains a NUL character",
            )
        })?);
        for arg in &args {
            argv_cstrings.push(CString::new(arg.as_bytes()).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "command argument contains a NUL character",
                )
            })?);
        }
        let mut argv: Vec<*const c_char> = argv_cstrings.iter().map(|s| s.as_ptr()).collect();
        argv.push(null());

        let env_cstrings = build_env_cstrings(&env)?;
        let mut envp: Vec<*const c_char> = env_cstrings.iter().map(|s| s.as_ptr()).collect();
        envp.push(null());

        let initial_size = pack_size(size);
        let mut ws = unpack_winsize(initial_size);
        let (master, slave, pts_name) = open_pty_pair(&mut ws)?;
        let (exec_err_read, exec_err_write) = pipe_cloexec()?;
        let (wake_read, wake_write) = pipe_cloexec()?;
        set_nonblocking(wake_read.as_raw_fd())?;
        set_nonblocking(wake_write.as_raw_fd())?;

        // Prepare separate dup'd master handles before forking so shutdown never
        // races on a shared raw fd.
        let master_read = dup_cloexec(master.as_raw_fd())?;
        let master_write = dup_cloexec(master.as_raw_fd())?;
        set_nonblocking(master_read.as_raw_fd())?;
        set_nonblocking(master_write.as_raw_fd())?;

        let parent_fds = [
            master.as_raw_fd(),
            master_read.as_raw_fd(),
            master_write.as_raw_fd(),
            wake_read.as_raw_fd(),
            wake_write.as_raw_fd(),
            exec_err_read.as_raw_fd(),
        ];
        let highest_known_fd = parent_fds
            .into_iter()
            .chain([exec_err_write.as_raw_fd(), slave.as_raw_fd()])
            .max()
            .unwrap_or(3);
        let child_spec = ChildExecSpec {
            parent_fds,
            exec_err_write_fd: exec_err_write.as_raw_fd(),
            slave_fd: slave.as_raw_fd(),
            max_fd: max_open_fd(highest_known_fd),
            cwd: cwd_cstr.as_ptr(),
            program: program_cstr.as_ptr(),
            argv: argv.as_ptr(),
            envp: envp.as_ptr(),
        };

        // Block async signals on the spawning thread across fork so the child
        // cannot invoke a parent signal handler before resetting dispositions.
        let mut block_set: libc::sigset_t = unsafe { std::mem::zeroed() };
        let mut old_mask: libc::sigset_t = unsafe { std::mem::zeroed() };
        let mask_saved = unsafe {
            libc::sigfillset(&mut block_set);
            for sig in [
                libc::SIGSEGV,
                libc::SIGBUS,
                libc::SIGFPE,
                libc::SIGILL,
                libc::SIGABRT,
                libc::SIGTRAP,
                libc::SIGSYS,
            ] {
                let _ = libc::sigdelset(&mut block_set, sig);
            }
            libc::pthread_sigmask(libc::SIG_SETMASK, &block_set, &mut old_mask) == 0
        };

        let child_pid = unsafe { libc::fork() };
        if child_pid == 0 {
            // Child process: strictly async-signal-safe operations only.
            unsafe {
                child_exec(child_spec);
            }
        }
        let fork_err = (child_pid < 0).then(io::Error::last_os_error);
        if mask_saved {
            unsafe {
                let _ = libc::pthread_sigmask(libc::SIG_SETMASK, &old_mask, null_mut());
            }
        }
        if let Some(error) = fork_err {
            return Err(error);
        }

        // Parent closes slave and exec-error write end immediately so EOF/EIO works.
        drop(slave);
        drop(exec_err_write);

        match read_exec_error(exec_err_read.as_raw_fd()) {
            Ok(None) => {}
            Ok(Some(child_errno)) => {
                reap_child_blocking(child_pid);
                return Err(io::Error::from_raw_os_error(child_errno));
            }
            Err(error) => {
                kill_process_group(child_pid, libc::SIGKILL);
                reap_child_blocking(child_pid);
                return Err(error);
            }
        }
        drop(exec_err_read);

        // Seed the cached foreground process name on the background spawn thread so
        // callers never perform synchronous procfs/sysctl I/O on the foreground thread.
        let initial_fg = foreground_pgrp(master.as_raw_fd());
        let shared = Arc::new(Shared {
            stopped: AtomicBool::new(false),
            cancel_io: AtomicBool::new(false),
            size: AtomicU32::new(initial_size),
            wake_write,
            foreground_job: AtomicBool::new(initial_fg.is_some_and(|group| group != child_pid)),
            foreground_process: Mutex::new(initial_fg.and_then(read_process_name)),
        });
        let (events, receiver) = mpsc::sync_channel(OUTPUT_SLOTS + 1);
        let (input, input_rx) = mpsc::sync_channel(INPUT_SLOTS);

        let mut owner = SessionOwner {
            child_pid,
            initial_size,
            shared: Arc::clone(&shared),
            master: Some(master),
            wake_read: Some(wake_read),
            reader: None,
            writer: None,
            started: false,
            reaped: false,
            sent_sigkill: false,
            wait_timed_out: false,
            shut_down: false,
        };

        let (ready, ready_rx) = mpsc::sync_channel(2);
        let reader_ready = ready.clone();
        let output_events = events.clone();
        let output_shared = Arc::clone(&shared);
        let reader = match thread::Builder::new()
            .name("kettu-pty-output".into())
            .spawn(move || {
                let _ = reader_ready.send(());
                let clean_eof = read_output(master_read, output_events, &output_shared);
                if !clean_eof {
                    output_shared.stop();
                }
            }) {
            Ok(handle) => handle,
            Err(error) => {
                owner.shared.stop();
                owner.shared.cancel_io.store(true, Ordering::Release);
                return Err(error);
            }
        };
        owner.reader = Some(reader);

        let input_shared = Arc::clone(&shared);
        let writer = match thread::Builder::new()
            .name("kettu-pty-input".into())
            .spawn(move || {
                let _ = ready.send(());
                let clean = write_input(master_write, input_rx, &input_shared);
                if !clean {
                    input_shared.stop();
                }
            }) {
            Ok(handle) => handle,
            Err(error) => {
                owner.shared.stop();
                owner.shared.cancel_io.store(true, Ordering::Release);
                return Err(error);
            }
        };
        owner.writer = Some(writer);

        for _ in 0..2 {
            if ready_rx.recv_timeout(IO_TIMEOUT).is_err() {
                owner.shared.stop();
                owner.shared.cancel_io.store(true, Ordering::Release);
                drop(owner);
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for PTY I/O workers",
                ));
            }
        }

        let pid = child_pid as u32;
        if let Err(error) = thread::Builder::new()
            .name("kettu-pty-session".into())
            .spawn(move || {
                let code = owner.wait();
                owner.shutdown();
                if let Some(code) = code {
                    send_exit(&events, code);
                }
            })
        {
            shared.stop();
            shared.cancel_io.store(true, Ordering::Release);
            return Err(error);
        }

        Ok((
            Self {
                pid,
                pts_name,
                input,
                shared,
            },
            receiver,
        ))
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Job control transfers the PTY to a different process group until the shell resumes.
    pub fn has_foreground_job(&self) -> bool {
        !self.shared.stopped() && self.shared.foreground_job.load(Ordering::Acquire)
    }

    /// Returns the slave PTY device path (for example `/dev/pts/3` or `/dev/ttys003`).
    pub fn pts_name(&self) -> Option<String> {
        self.pts_name.clone()
    }

    /// Returns the latest cached foreground process name read by the session owner thread.
    ///
    /// Never performs synchronous file I/O on the calling thread.
    pub fn foreground_process(&self) -> Option<String> {
        if self.shared.stopped() {
            return None;
        }
        self.shared
            .foreground_process
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }

    /// Enqueues the whole write without truncation. Returns `false` if closed, empty, or full.
    pub fn write(&self, data: Vec<u8>) -> bool {
        !self.shared.stopped()
            && !data.is_empty()
            && self.input.try_send(data.into_boxed_slice()).is_ok()
    }

    pub fn resize(&self, size: PtySize) {
        if !self.shared.stopped() {
            self.shared.size.store(pack_size(size), Ordering::Release);
            self.shared.wake();
        }
    }

    pub fn terminate(&self) {
        self.shared.stop();
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.terminate();
    }
}

struct SessionOwner {
    child_pid: libc::pid_t,
    initial_size: u32,
    shared: Arc<Shared>,
    master: Option<OwnedFd>,
    wake_read: Option<OwnedFd>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
    started: bool,
    reaped: bool,
    sent_sigkill: bool,
    wait_timed_out: bool,
    shut_down: bool,
}

impl SessionOwner {
    fn wait(&mut self) -> Option<i32> {
        self.started = true;
        let mut size = self.initial_size;
        let mut termination_started: Option<Instant> = None;
        let mut last_fg_pgrp: Option<libc::pid_t> = None;
        let mut last_fg_refresh: Option<Instant> = None;

        loop {
            if !self.reaped {
                match peek_child_exited(self.child_pid) {
                    PeekStatus::Exited => {
                        // Kill any remaining foreground/session-leader descendants while the
                        // leader is still an unreaped zombie so its PID cannot be reused.
                        if self.shared.stopped() && !self.sent_sigkill {
                            self.signal_session(libc::SIGKILL);
                            self.sent_sigkill = true;
                        }
                        match try_wait_child(self.child_pid) {
                            WaitStatus::Exited(code) => {
                                self.reaped = true;
                                return Some(code);
                            }
                            WaitStatus::Error => {
                                self.reaped = true;
                                return None;
                            }
                            WaitStatus::Running => {}
                        }
                    }
                    PeekStatus::Unsupported => match try_wait_child(self.child_pid) {
                        WaitStatus::Exited(code) => {
                            self.reaped = true;
                            return Some(code);
                        }
                        WaitStatus::Error => {
                            self.reaped = true;
                            return None;
                        }
                        WaitStatus::Running => {}
                    },
                    PeekStatus::Error => {
                        self.reaped = true;
                        return None;
                    }
                    PeekStatus::Running => {}
                }
            }

            if self.shared.stopped() {
                match termination_started {
                    None => {
                        self.signal_session(libc::SIGHUP);
                        self.signal_session(libc::SIGTERM);
                        self.signal_session(libc::SIGCONT);
                        termination_started = Some(Instant::now());
                    }
                    Some(started) => {
                        let elapsed = started.elapsed();
                        if !self.sent_sigkill && elapsed >= SIGTERM_GRACE {
                            self.signal_session(libc::SIGKILL);
                            self.sent_sigkill = true;
                        }
                        if elapsed >= IO_TIMEOUT {
                            self.wait_timed_out = true;
                            return None;
                        }
                    }
                }
            } else {
                let next = self.shared.size.load(Ordering::Acquire);
                if next != size {
                    if let Some(master) = &self.master {
                        let ws = unpack_winsize(next);
                        #[allow(clippy::useless_conversion)]
                        let request = libc::TIOCSWINSZ.into();
                        let rc = unsafe { libc::ioctl(master.as_raw_fd(), request, &ws) };
                        if rc < 0 {
                            self.shared.stop();
                        }
                    }
                    size = next;
                }
                self.refresh_foreground_process(&mut last_fg_pgrp, &mut last_fg_refresh);
            }

            if let Some(wake_read) = &self.wake_read {
                let mut pfd = libc::pollfd {
                    fd: wake_read.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                let rc = unsafe { libc::poll(&mut pfd, 1, POLL.as_millis() as libc::c_int) };
                if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
                    drain_wake_pipe(wake_read.as_raw_fd());
                }
            } else {
                thread::sleep(POLL);
            }
        }
    }

    fn refresh_foreground_process(
        &self,
        last_fg_pgrp: &mut Option<libc::pid_t>,
        last_fg_refresh: &mut Option<Instant>,
    ) {
        let fg_pgrp = self
            .master
            .as_ref()
            .and_then(|master| foreground_pgrp(master.as_raw_fd()));
        let needs_refresh = fg_pgrp != *last_fg_pgrp
            || last_fg_refresh.is_none_or(|t| t.elapsed() >= FG_REFRESH_INTERVAL);
        if !needs_refresh {
            return;
        }
        // A failed sample does not establish that the shell has regained control.
        if let Some(group) = fg_pgrp {
            self.shared
                .foreground_job
                .store(group != self.child_pid, Ordering::Release);
        }
        let name = fg_pgrp.and_then(read_process_name);
        self.shared.set_foreground_process(name);
        *last_fg_pgrp = fg_pgrp;
        *last_fg_refresh = Some(Instant::now());
    }

    fn signal_foreground_pgrp(&self, signal: libc::c_int) {
        let Some(master) = &self.master else {
            return;
        };
        let Some(fg_pgrp) = foreground_pgrp(master.as_raw_fd()) else {
            return;
        };
        if fg_pgrp <= 1 || fg_pgrp == self.child_pid || fg_pgrp == own_pgrp() {
            return;
        }
        // After the session leader is reaped, only signal a foreground group that
        // demonstrably still belongs to this session.
        if self.reaped && !belongs_to_session(fg_pgrp, self.child_pid) {
            return;
        }
        unsafe {
            let _ = libc::kill(-fg_pgrp, signal);
        }
    }

    fn signal_session(&self, signal: libc::c_int) {
        self.signal_foreground_pgrp(signal);
        if !self.reaped {
            kill_process_group(self.child_pid, signal);
        }
    }

    fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        let was_stopped = self.shared.stopped();
        self.shared.stop();
        self.shared.clear_foreground_process();
        if !self.started {
            self.shared.cancel_io.store(true, Ordering::Release);
        }

        if !self.reaped {
            self.signal_session(libc::SIGKILL);
            self.sent_sigkill = true;
            if self.wait_timed_out {
                if !matches!(try_wait_child(self.child_pid), WaitStatus::Running) {
                    self.reaped = true;
                }
            } else {
                let deadline = Instant::now() + IO_TIMEOUT;
                while Instant::now() < deadline {
                    match try_wait_child(self.child_pid) {
                        WaitStatus::Exited(_) | WaitStatus::Error => {
                            self.reaped = true;
                            break;
                        }
                        WaitStatus::Running => thread::sleep(POLL),
                    }
                }
            }
        } else {
            // Never signal `child_pid` after reaping to avoid killing a reused PID.
            self.signal_foreground_pgrp(libc::SIGHUP);
            self.signal_foreground_pgrp(libc::SIGKILL);
        }

        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
        if let Some(reader) = self.reader.take() {
            let drain_window = if was_stopped {
                SIGTERM_GRACE
            } else {
                IO_TIMEOUT
            };
            let deadline = Instant::now() + drain_window;
            while !reader.is_finished() && Instant::now() < deadline {
                thread::sleep(POLL);
            }
            if !reader.is_finished() {
                self.shared.cancel_io.store(true, Ordering::Release);
            }
            let _ = reader.join();
        }
        drop(self.master.take());
        drop(self.wake_read.take());
    }
}

impl Drop for SessionOwner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

enum PeekStatus {
    Running,
    Exited,
    Error,
    Unsupported,
}

enum WaitStatus {
    Running,
    Exited(i32),
    Error,
}

fn peek_child_exited(pid: libc::pid_t) -> PeekStatus {
    loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if rc == 0 {
            return if info.si_signo != 0 {
                PeekStatus::Exited
            } else {
                PeekStatus::Running
            };
        }
        match io::Error::last_os_error().raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::ENOSYS | libc::EPERM) => return PeekStatus::Unsupported,
            _ => return PeekStatus::Error,
        }
    }
}

fn try_wait_child(pid: libc::pid_t) -> WaitStatus {
    let mut status: libc::c_int = 0;
    loop {
        let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if rc == 0 {
            return WaitStatus::Running;
        }
        if rc == pid {
            let code = if libc::WIFEXITED(status) {
                libc::WEXITSTATUS(status)
            } else if libc::WIFSIGNALED(status) {
                128 + libc::WTERMSIG(status)
            } else {
                1
            };
            return WaitStatus::Exited(code);
        }
        if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return WaitStatus::Error;
    }
}

fn reap_child_blocking(pid: libc::pid_t) {
    let mut status: libc::c_int = 0;
    loop {
        let rc = unsafe { libc::waitpid(pid, &mut status, 0) };
        if rc >= 0 {
            return;
        }
        if io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return;
        }
    }
}

fn kill_process_group(pid: libc::pid_t, signal: libc::c_int) {
    // Guard against pid <= 1: POSIX `kill(-1, sig)` broadcasts to every process
    // the user is allowed to signal.
    if pid <= 1 || pid == own_pgrp() {
        return;
    }
    unsafe {
        let _ = libc::kill(-pid, signal);
        let _ = libc::kill(pid, signal);
    }
}

fn foreground_pgrp(master_fd: RawFd) -> Option<libc::pid_t> {
    let pgrp = unsafe { libc::tcgetpgrp(master_fd) };
    (pgrp > 1).then_some(pgrp)
}

fn own_pgrp() -> libc::pid_t {
    unsafe { libc::getpgrp() }
}

fn belongs_to_session(pid: libc::pid_t, session_id: libc::pid_t) -> bool {
    pid > 1 && session_id > 1 && unsafe { libc::getsid(pid) } == session_id
}

#[cfg(target_os = "linux")]
fn read_process_name(pid: libc::pid_t) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    if let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) {
        let end = cmdline
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(cmdline.len());
        if end > 0 {
            let argv0 = String::from_utf8_lossy(&cmdline[..end]).trim().to_owned();
            if !argv0.is_empty() {
                return Some(argv0);
            }
        }
    }
    if let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) {
        let name = comm.trim();
        if !name.is_empty() {
            return Some(name.to_owned());
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn read_process_name(pid: libc::pid_t) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    let mut buf = [0u8; 256];
    let len = unsafe {
        libc::proc_name(
            pid,
            buf.as_mut_ptr().cast::<libc::c_void>(),
            buf.len() as u32,
        )
    };
    if len <= 0 {
        return None;
    }
    let slice = &buf[..(len as usize).min(buf.len())];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    let name = String::from_utf8_lossy(&slice[..end]).trim().to_owned();
    (!name.is_empty()).then_some(name)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn read_process_name(_pid: libc::pid_t) -> Option<String> {
    None
}

fn drain_wake_pipe(fd: RawFd) {
    let mut buf = [0u8; 64];
    loop {
        let rc = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if rc <= 0 {
            break;
        }
    }
}

/// Drains PTY output into the bounded event channel.
///
/// Returns `true` on natural EOF/EIO, or `false` if terminated due to consumer
/// disconnect, cancellation, or unexpected I/O error. While the session is active,
/// full-channel backpressure (for example during `pause()`) waits rather than
/// killing the shell.
fn read_output(master: OwnedFd, events: SyncSender<PtyEvent>, shared: &Shared) -> bool {
    let mut buffer = [0u8; OUTPUT_CHUNK];
    let fd = master.as_raw_fd();
    loop {
        if shared.cancel_io.load(Ordering::Acquire) {
            return false;
        }
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, POLL.as_millis() as libc::c_int) };
        if ready < 0 {
            if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return false;
        }
        if ready == 0 {
            continue;
        }

        if (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
            let count = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
            if count == 0 {
                return true;
            }
            if count < 0 {
                let err = io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if err == libc::EINTR {
                    continue;
                }
                if err == libc::EAGAIN || err == libc::EWOULDBLOCK {
                    if (pfd.revents & (libc::POLLHUP | libc::POLLERR)) != 0 {
                        return true;
                    }
                    continue;
                }
                if err == libc::EIO {
                    // Linux signals slave close via EIO once all buffered bytes are read.
                    return true;
                }
                return false;
            }

            let mut event = PtyEvent::Output(buffer[..count as usize].to_vec());
            let mut stop_deadline: Option<Instant> = None;
            loop {
                match events.try_send(event) {
                    Ok(()) => break,
                    Err(TrySendError::Disconnected(_)) => return false,
                    Err(TrySendError::Full(pending)) => {
                        if shared.cancel_io.load(Ordering::Acquire) {
                            return false;
                        }
                        if shared.stopped() {
                            let deadline =
                                *stop_deadline.get_or_insert_with(|| Instant::now() + IO_TIMEOUT);
                            if Instant::now() >= deadline {
                                return false;
                            }
                        } else {
                            stop_deadline = None;
                        }
                        event = pending;
                        thread::sleep(POLL);
                    }
                }
            }
        } else if (pfd.revents & libc::POLLNVAL) != 0 {
            return false;
        }
    }
}

/// Writes queued input chunks to the PTY master without terminating an active
/// session when the slave temporarily backpressures input.
///
/// Returns `true` on normal stop or slave hangup, or `false` on unexpected I/O
/// error or input channel disconnect.
fn write_input(master: OwnedFd, input: mpsc::Receiver<Box<[u8]>>, shared: &Shared) -> bool {
    let fd = master.as_raw_fd();
    while !shared.stopped() {
        let data = match input.recv_timeout(POLL) {
            Ok(data) => data,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return false,
        };
        let mut remaining = data.as_ref();
        while !remaining.is_empty() && !shared.stopped() {
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLOUT,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pfd, 1, POLL.as_millis() as libc::c_int) };
            if ready < 0 {
                if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return false;
            }
            if ready == 0 {
                continue;
            }
            if (pfd.revents & libc::POLLHUP) != 0 {
                return true;
            }
            if (pfd.revents & (libc::POLLERR | libc::POLLNVAL)) != 0 {
                return false;
            }
            if (pfd.revents & libc::POLLOUT) != 0 {
                let chunk_len = remaining.len().min(OUTPUT_CHUNK);
                let written = unsafe { libc::write(fd, remaining.as_ptr().cast(), chunk_len) };
                if written > 0 {
                    remaining = &remaining[written as usize..];
                    continue;
                }
                if written == 0 {
                    return false;
                }
                let err = io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if err == libc::EINTR || err == libc::EAGAIN || err == libc::EWOULDBLOCK {
                    continue;
                }
                if err == libc::EIO {
                    return true;
                }
                return false;
            }
        }
    }
    true
}

fn open_pty_pair(ws: &mut libc::winsize) -> io::Result<(OwnedFd, OwnedFd, Option<String>)> {
    let mut master: RawFd = -1;
    let mut slave: RawFd = -1;
    let rc = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            null_mut(),
            null_mut(),
            std::ptr::from_mut(ws),
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    let master = unsafe { OwnedFd::from_raw_fd(master) };
    let slave = unsafe { OwnedFd::from_raw_fd(slave) };
    set_cloexec(master.as_raw_fd())?;
    set_cloexec(slave.as_raw_fd())?;
    let pts_name = pts_name_for_fd(slave.as_raw_fd());
    Ok((master, slave, pts_name))
}

fn pts_name_for_fd(fd: RawFd) -> Option<String> {
    let mut len = 256usize;
    loop {
        let mut buf = vec![0u8; len];
        let rc = unsafe { libc::ttyname_r(fd, buf.as_mut_ptr().cast::<c_char>(), buf.len()) };
        if rc == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            let name = std::str::from_utf8(&buf[..end]).ok()?.trim();
            return (!name.is_empty()).then(|| name.to_owned());
        }
        if rc == libc::ERANGE && len < 4096 {
            len *= 2;
            continue;
        }
        return None;
    }
}

fn pipe_cloexec() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1 as RawFd; 2];
    #[cfg(target_os = "linux")]
    {
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        Ok((read, write))
    }
    #[cfg(not(target_os = "linux"))]
    {
        if unsafe { libc::pipe(fds.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        set_cloexec(read.as_raw_fd())?;
        set_cloexec(write.as_raw_fd())?;
        Ok((read, write))
    }
}

fn dup_cloexec(fd: RawFd) -> io::Result<OwnedFd> {
    let duped = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if duped < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(duped) })
}

fn set_cloexec(fd: RawFd) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn max_open_fd(min_fd: RawFd) -> RawFd {
    let mut rl = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    let limit = if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) } == 0
        && rl.rlim_cur != libc::RLIM_INFINITY
        && rl.rlim_cur > 0
    {
        rl.rlim_cur.min(FALLBACK_MAX_FD) as RawFd
    } else {
        4096
    };
    limit.max(min_fd)
}

fn unpack_winsize(packed: u32) -> libc::winsize {
    let (cols, rows) = unpack_size_pair(packed);
    libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

fn build_env_cstrings(env: &BTreeMap<String, String>) -> io::Result<Vec<CString>> {
    validate_env(env)?;
    let mut out = Vec::with_capacity(env.len());
    for (name, value) in env {
        let mut entry = Vec::with_capacity(name.len() + 1 + value.len());
        entry.extend_from_slice(name.as_bytes());
        entry.push(b'=');
        entry.extend_from_slice(value.as_bytes());
        out.push(CString::new(entry).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid environment variable name or value",
            )
        })?);
    }
    Ok(out)
}

/// Resolves `file` without reading the host process environment.
///
/// Paths containing `/` are passed directly to `execve`; bare names are searched
/// exclusively in caller-provided `env["PATH"]`.
fn resolve_program(file: &str, cwd: &Path, env: &BTreeMap<String, String>) -> io::Result<CString> {
    if file.contains('/') {
        return CString::new(file.as_bytes()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "executable path contains a NUL character",
            )
        });
    }
    let Some(path_var) = env.get("PATH") else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "executable not found: caller environment has no PATH",
        ));
    };
    for dir in path_var.split(':') {
        if dir.is_empty() {
            continue;
        }
        let base = Path::new(dir);
        let candidate = if base.is_absolute() {
            base.join(file)
        } else {
            cwd.join(base).join(file)
        };
        if let Ok(cstr) = CString::new(candidate.as_os_str().as_bytes())
            && std::fs::metadata(&candidate).is_ok_and(|meta| meta.is_file())
            && unsafe { libc::access(cstr.as_ptr(), libc::X_OK) } == 0
        {
            return Ok(cstr);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "executable not found in caller PATH",
    ))
}

fn read_exec_error(fd: RawFd) -> io::Result<Option<i32>> {
    let mut buf = [0u8; 4];
    let mut read_total = 0usize;
    while read_total < buf.len() {
        let rc = unsafe {
            libc::read(
                fd,
                buf[read_total..].as_mut_ptr().cast(),
                buf.len() - read_total,
            )
        };
        if rc == 0 {
            break;
        }
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(err);
        }
        read_total += rc as usize;
    }
    if read_total == 0 {
        Ok(None)
    } else if read_total == buf.len() {
        Ok(Some(i32::from_ne_bytes(buf)))
    } else {
        Err(io::Error::other("child process failed during exec"))
    }
}

struct ChildExecSpec {
    parent_fds: [RawFd; 6],
    exec_err_write_fd: RawFd,
    slave_fd: RawFd,
    max_fd: RawFd,
    cwd: *const c_char,
    program: *const c_char,
    argv: *const *const c_char,
    envp: *const *const c_char,
}

unsafe fn child_exec(spec: ChildExecSpec) -> ! {
    unsafe {
        for fd in spec.parent_fds {
            let _ = libc::close(fd);
        }

        // Move exec-error pipe out of stdio slots 0..=2 before dup2 and ensure CLOEXEC.
        let mut exec_err_write_fd = spec.exec_err_write_fd;
        if exec_err_write_fd <= 2 {
            let moved = libc::fcntl(exec_err_write_fd, libc::F_DUPFD_CLOEXEC, 3);
            if moved < 0 {
                child_fail(exec_err_write_fd);
            }
            let _ = libc::close(exec_err_write_fd);
            exec_err_write_fd = moved;
        } else if libc::fcntl(exec_err_write_fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
            child_fail(exec_err_write_fd);
        }

        if libc::setsid() < 0 {
            child_fail(exec_err_write_fd);
        }
        #[allow(clippy::useless_conversion)]
        let sctty_req = libc::TIOCSCTTY.into();
        if libc::ioctl(spec.slave_fd, sctty_req, 0 as libc::c_int) < 0 {
            child_fail(exec_err_write_fd);
        }
        if libc::chdir(spec.cwd) < 0 {
            child_fail(exec_err_write_fd);
        }

        for target in 0..=2 {
            if spec.slave_fd == target {
                if libc::fcntl(target, libc::F_SETFD, 0) < 0 {
                    child_fail(exec_err_write_fd);
                }
            } else {
                while libc::dup2(spec.slave_fd, target) < 0 {
                    if last_errno() != libc::EINTR {
                        child_fail(exec_err_write_fd);
                    }
                }
            }
        }
        if spec.slave_fd > 2 {
            let _ = libc::close(spec.slave_fd);
        }

        // Close every descriptor >= 3 except exec_err_write_fd (which has FD_CLOEXEC)
        // so the child never inherits extra open descriptors from the host process.
        close_extra_fds(exec_err_write_fd, spec.max_fd.max(exec_err_write_fd));

        // Reset signal dispositions before unblocking so no parent handler can fire.
        reset_child_signals();

        libc::execve(spec.program, spec.argv, spec.envp);
        child_fail(exec_err_write_fd);
    }
}

unsafe fn close_extra_fds(keep_fd: RawFd, max_fd: RawFd) {
    #[cfg(target_os = "linux")]
    unsafe {
        let lower_ok = keep_fd <= 3
            || libc::syscall(
                libc::SYS_close_range,
                3 as libc::c_uint,
                (keep_fd - 1) as libc::c_uint,
                0 as libc::c_uint,
            ) == 0;
        let upper_ok = libc::syscall(
            libc::SYS_close_range,
            (keep_fd as libc::c_uint) + 1,
            libc::c_uint::MAX,
            0 as libc::c_uint,
        ) == 0;
        if lower_ok && upper_ok {
            return;
        }
    }

    unsafe {
        let mut fd = 3;
        while fd <= max_fd {
            if fd != keep_fd {
                let _ = libc::close(fd);
            }
            fd += 1;
        }
    }
}

unsafe fn reset_child_signals() {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = libc::SIG_DFL;
        let _ = libc::sigemptyset(&mut sa.sa_mask);
        sa.sa_flags = 0;

        for sig in [
            libc::SIGHUP,
            libc::SIGINT,
            libc::SIGQUIT,
            libc::SIGPIPE,
            libc::SIGALRM,
            libc::SIGTERM,
            libc::SIGUSR1,
            libc::SIGUSR2,
            libc::SIGCHLD,
            libc::SIGCONT,
            libc::SIGTSTP,
            libc::SIGTTIN,
            libc::SIGTTOU,
            libc::SIGURG,
            libc::SIGXCPU,
            libc::SIGXFSZ,
            libc::SIGVTALRM,
            libc::SIGPROF,
            libc::SIGWINCH,
            libc::SIGABRT,
            libc::SIGTRAP,
        ] {
            let _ = libc::sigaction(sig, &sa, null_mut());
        }

        let mut empty: libc::sigset_t = std::mem::zeroed();
        let _ = libc::sigemptyset(&mut empty);
        let _ = libc::sigprocmask(libc::SIG_SETMASK, &empty, null_mut());
    }
}

unsafe fn last_errno() -> libc::c_int {
    #[cfg(target_os = "linux")]
    unsafe {
        *libc::__errno_location()
    }
    #[cfg(target_os = "macos")]
    unsafe {
        *libc::__error()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO)
    }
}

unsafe fn child_fail(err_fd: RawFd) -> ! {
    let code = unsafe { last_errno() };
    let code = if code == 0 { libc::EIO } else { code };
    let bytes = code.to_ne_bytes();
    let mut written = 0usize;
    unsafe {
        while written < bytes.len() {
            let rc = libc::write(
                err_fd,
                bytes[written..].as_ptr().cast(),
                bytes.len() - written,
            );
            if rc > 0 {
                written += rc as usize;
            } else if rc < 0 && last_errno() == libc::EINTR {
                continue;
            } else {
                break;
            }
        }
        libc::_exit(127);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input_session(capacity: usize) -> (PtySession, mpsc::Receiver<Box<[u8]>>) {
        let (input, receiver) = mpsc::sync_channel(capacity);
        let (_wake_read, wake_write) = pipe_cloexec().unwrap();
        set_nonblocking(wake_write.as_raw_fd()).unwrap();
        (
            PtySession {
                pid: 0,
                pts_name: None,
                input,
                shared: Arc::new(Shared {
                    stopped: AtomicBool::new(false),
                    cancel_io: AtomicBool::new(false),
                    size: AtomicU32::new(0),
                    wake_write,
                    foreground_job: AtomicBool::new(false),
                    foreground_process: Mutex::new(None),
                }),
            },
            receiver,
        )
    }

    #[test]
    fn large_paste_is_queued_whole_and_backpressure_is_explicit() {
        let (session, receiver) = input_session(1);
        for length in [128 * 1024, 2 * 1024 * 1024] {
            let paste = vec![b'x'; length];
            assert!(session.write(paste.clone()));
            assert!(!session.write(vec![b'y']));
            assert_eq!(receiver.try_recv().unwrap().as_ref(), paste.as_slice());
        }
        assert!(!session.write(Vec::new()));
        assert!(receiver.try_recv().is_err());
        session.terminate();
        session.terminate();
        assert!(!session.write(vec![b'x'; 128 * 1024]));
    }

    #[test]
    fn burst_of_256_keystrokes_preserves_every_byte_and_reports_saturation() {
        let (session, receiver) = input_session(INPUT_SLOTS);
        for key in 0..256 {
            assert!(session.write(vec![key as u8]));
        }
        assert!(!session.write(vec![b'x']));
        for key in 0..256 {
            assert_eq!(receiver.try_recv().unwrap().as_ref(), &[key as u8]);
        }
        assert!(receiver.try_recv().is_err());
        assert!(session.write(vec![b'y']));
        assert_eq!(receiver.try_recv().unwrap().as_ref(), b"y");
    }

    #[test]
    fn spawn_fails_on_invalid_cwd_without_fallback() {
        let missing =
            std::env::temp_dir().join(format!("kettu-unix-pty-missing-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&missing);
        let result = PtySession::spawn(
            "/bin/sh".into(),
            vec!["-c".into(), "exit 0".into()],
            missing,
            BTreeMap::new(),
            PtySize { cols: 80, rows: 24 },
        );
        assert!(result.is_err());
    }

    #[test]
    fn resolve_program_never_uses_host_path() {
        let cwd = std::env::current_dir().unwrap();
        let err = resolve_program("sh", &cwd, &BTreeMap::new()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn pty_preserves_pre_exit_output_and_isolates_env() {
        let env = BTreeMap::from([("KETTU_PTY_ONLY".into(), "isolated_ok_42".into())]);
        let (session, events) = PtySession::spawn(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "printf 'ONLY=%s HOST=%s\\n' \"$KETTU_PTY_ONLY\" \"${HOME:-unset}\"".into(),
            ],
            std::env::current_dir().unwrap(),
            env,
            PtySize { cols: 80, rows: 24 },
        )
        .expect("spawn /bin/sh in PTY");
        assert!(session.pid() > 0);
        assert!(
            session
                .pts_name()
                .as_deref()
                .is_some_and(|p| p.starts_with("/dev/"))
        );

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut output = String::new();
        let mut exited = None;
        while Instant::now() < deadline {
            match events.recv_timeout(Duration::from_millis(200)) {
                Ok(PtyEvent::Output(bytes)) => output.push_str(&String::from_utf8_lossy(&bytes)),
                Ok(PtyEvent::Exited(code)) => {
                    exited = Some(code);
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        assert_eq!(exited, Some(0), "output was: {output:?}");
        assert!(output.contains("ONLY=isolated_ok_42"), "output: {output:?}");
        assert!(
            output.contains("HOST=unset"),
            "host HOME leaked: {output:?}"
        );
    }

    #[test]
    fn pts_name_and_foreground_process_are_cached_for_live_session() {
        let env = BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
        let (session, _events) = PtySession::spawn(
            "/bin/sh".into(),
            vec!["-c".into(), "exec sleep 30".into()],
            std::env::current_dir().unwrap(),
            env,
            PtySize { cols: 80, rows: 24 },
        )
        .expect("spawn /bin/sh");

        let pts = session.pts_name().expect("pts_name should be present");
        assert!(pts.starts_with("/dev/"), "unexpected pts_name: {pts:?}");

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_sleep = false;
        while Instant::now() < deadline {
            if let Some(name) = session.foreground_process()
                && name.contains("sleep")
            {
                saw_sleep = true;
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
        assert!(
            saw_sleep,
            "expected cached foreground_process to report sleep, got {:?}",
            session.foreground_process()
        );

        session.terminate();
        assert_eq!(session.foreground_process(), None);
    }

    #[test]
    fn child_does_not_inherit_extra_open_fds() {
        let mut fds = [-1 as RawFd; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let pipe_read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let pipe_write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        // Explicitly clear FD_CLOEXEC to simulate an inherited host descriptor.
        assert_eq!(
            unsafe { libc::fcntl(pipe_write.as_raw_fd(), libc::F_SETFD, 0) },
            0
        );
        set_nonblocking(pipe_read.as_raw_fd()).unwrap();

        let env = BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
        let (session, _events) = PtySession::spawn(
            "/bin/sh".into(),
            vec!["-c".into(), "sleep 30".into()],
            std::env::current_dir().unwrap(),
            env,
            PtySize { cols: 80, rows: 24 },
        )
        .expect("spawn /bin/sh");

        drop(pipe_write);
        let mut pfd = libc::pollfd {
            fd: pipe_read.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, 1000) };
        let mut byte = [0u8; 1];
        let count = unsafe { libc::read(pipe_read.as_raw_fd(), byte.as_mut_ptr().cast(), 1) };
        session.terminate();

        assert!(
            ready > 0,
            "pipe did not reach EOF; child inherited pipe_write"
        );
        assert_eq!(count, 0, "expected EOF on pipe_read");
    }

    #[test]
    fn paused_backpressure_waits_without_stopping_active_session() {
        let (pipe_read, pipe_write) = pipe_cloexec().unwrap();
        set_nonblocking(pipe_read.as_raw_fd()).unwrap();
        let (_wake_read, wake_write) = pipe_cloexec().unwrap();
        set_nonblocking(wake_write.as_raw_fd()).unwrap();

        let shared = Arc::new(Shared {
            stopped: AtomicBool::new(false),
            cancel_io: AtomicBool::new(false),
            size: AtomicU32::new(0),
            wake_write,
            foreground_job: AtomicBool::new(false),
            foreground_process: Mutex::new(None),
        });
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(PtyEvent::Output(b"first".to_vec())).unwrap();

        let reader_shared = Arc::clone(&shared);
        let handle = thread::spawn(move || read_output(pipe_read, tx, &reader_shared));

        let payload = b"second";
        assert_eq!(
            unsafe {
                libc::write(
                    pipe_write.as_raw_fd(),
                    payload.as_ptr().cast(),
                    payload.len(),
                )
            },
            payload.len() as isize
        );

        thread::sleep(Duration::from_millis(120));
        assert!(
            !shared.stopped(),
            "backpressure must not stop active session"
        );
        assert!(!handle.is_finished(), "reader should wait while paused");

        assert_eq!(rx.recv().unwrap(), PtyEvent::Output(b"first".to_vec()));
        assert_eq!(rx.recv().unwrap(), PtyEvent::Output(b"second".to_vec()));
        drop(pipe_write);
        assert!(handle.join().unwrap(), "expected clean EOF after resume");
        assert!(!shared.stopped());
    }

    #[test]
    fn termination_reaps_process_group_descendants() {
        let env = BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
        let (session, events) = PtySession::spawn(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "sleep 60 & echo KETTU_DESCENDANT_${!}_END; wait".into(),
            ],
            std::env::current_dir().unwrap(),
            env,
            PtySize { cols: 80, rows: 24 },
        )
        .expect("spawn /bin/sh with descendant");

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut output = String::new();
        let mut descendant_pid = None;
        while Instant::now() < deadline && descendant_pid.is_none() {
            match events.recv_timeout(Duration::from_millis(200)) {
                Ok(PtyEvent::Output(bytes)) => {
                    output.push_str(&String::from_utf8_lossy(&bytes));
                    if let Some((_, suffix)) = output.split_once("KETTU_DESCENDANT_")
                        && let Some((pid, _)) = suffix.split_once("_END")
                    {
                        descendant_pid = Some(pid.trim().parse::<libc::pid_t>().unwrap());
                    }
                }
                Ok(PtyEvent::Exited(code)) => {
                    panic!("shell exited before descendant marker, code {code}, output: {output:?}")
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("event channel closed before descendant marker, output: {output:?}")
                }
            }
        }
        let descendant_pid = descendant_pid.expect("descendant PID marker");

        session.terminate();
        let term_deadline = Instant::now() + Duration::from_secs(10);
        let mut exited = None;
        while Instant::now() < term_deadline {
            match events.recv_timeout(Duration::from_millis(200)) {
                Ok(PtyEvent::Output(_)) => {}
                Ok(PtyEvent::Exited(code)) => {
                    exited = Some(code);
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        assert!(exited.is_some(), "expected Exited event after terminate");

        let kill_deadline = Instant::now() + Duration::from_secs(3);
        let mut descendant_gone = false;
        while Instant::now() < kill_deadline {
            if unsafe { libc::kill(descendant_pid, 0) } != 0
                && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                descendant_gone = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(
            descendant_gone,
            "descendant PID {descendant_pid} still alive"
        );
    }
}
