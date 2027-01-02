// Adapted from Pinara (https://github.com/Ariember/Pinara)
// Original file: crates/pinara-engine/src/terminal/conpty/windows.rs
// Copyright (c) Ariember <zzzfraternity@gmail.com>
// SPDX-License-Identifier: GPL-3.0-only
//
// Modified for Kettu: renamed public types to PtySession/PtySize/PtyEvent,
// switched event delivery to std::sync::mpsc with io::Result, removed host
// environment inheritance and working-directory fallbacks, and added immediate
// wake-event signaling for resize and termination.

use std::cmp::Ordering as CmpOrdering;
use std::collections::BTreeMap;
use std::ffi::{OsStr, c_void};
use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::Console::{COORD, HPCON};
use windows_sys::Win32::System::IO::CancelSynchronousIo;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateEventW, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
    InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION,
    ResetEvent, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, SetEvent, TerminateProcess,
    UpdateProcThreadAttribute, WaitForMultipleObjects, WaitForSingleObject,
};

use super::windows_job::WindowsJobGroup;
use super::{
    INPUT_SLOTS, IO_TIMEOUT, OUTPUT_CHUNK, OUTPUT_SLOTS, POLL, PtyEvent, PtySize, pack_size,
    send_exit, unpack_size_pair, validate_cwd, validate_env,
};

pub struct PtySession {
    pid: u32,
    job: std::sync::Weak<WindowsJobGroup>,
    shared: Arc<Shared>,
}

struct Shared {
    input: SyncSender<Box<[u8]>>,
    stopped: AtomicBool,
    size: AtomicU32,
    write_started: AtomicU64,
    epoch: Instant,
    wake: WakeEvent,
}

impl Shared {
    fn stop(&self) {
        if !self.stopped.swap(true, Ordering::AcqRel) {
            self.wake.signal();
            // Wake a parked writer even when the client retains its session after exit.
            // A full queue already wakes it, and public writes cannot be empty.
            let _ = self.input.try_send(Box::default());
        }
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn write_wait(&self, elapsed: Duration) -> Duration {
        let started = self.write_started.load(Ordering::Acquire);
        if started == 0 {
            return IO_TIMEOUT;
        }
        IO_TIMEOUT.saturating_sub(elapsed.saturating_sub(Duration::from_millis(started - 1)))
    }
}

struct WakeEvent(OwnedHandle);

impl WakeEvent {
    fn new() -> io::Result<Self> {
        let handle = unsafe { CreateEventW(null(), 1, 0, null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    fn signal(&self) {
        unsafe {
            let _ = SetEvent(raw(&self.0));
        }
    }

    fn reset(&self) {
        unsafe {
            let _ = ResetEvent(raw(&self.0));
        }
    }

    fn handle(&self) -> HANDLE {
        raw(&self.0)
    }
}

impl PtySession {
    /// Spawns a real Windows ConPTY session with Job Object process-tree tracking.
    ///
    /// Call on a background thread. Uses only the caller-provided `env` and fails
    /// without fallback if `cwd` is invalid or missing.
    pub fn spawn(
        file: String,
        args: Vec<String>,
        cwd: PathBuf,
        env: BTreeMap<String, String>,
        size: PtySize,
    ) -> io::Result<(Self, Receiver<PtyEvent>)> {
        if file.is_empty() || file.contains(['\0', '"']) || file.ends_with('\\') {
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
        let mut command = format!("\"{file}\"");
        for arg in &args {
            command.push(' ');
            command.push_str(&quote_argument(arg));
        }
        let mut command = wide(OsStr::new(&command));
        if command.len() > 32767 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "command line exceeds Windows CreateProcessW limit",
            ));
        }

        let environment = environment_block(&env)?;
        let cwd = working_directory(&cwd)?;
        let api = ConsoleApi::load()?;
        let wake = WakeEvent::new()?;
        let initial_size = pack_size(size);
        let (input, input_rx) = mpsc::sync_channel(INPUT_SLOTS);
        let shared = Arc::new(Shared {
            input,
            stopped: AtomicBool::new(false),
            size: AtomicU32::new(initial_size),
            write_started: AtomicU64::new(0),
            epoch: Instant::now(),
            wake,
        });

        let (events, receiver) = mpsc::sync_channel(OUTPUT_SLOTS + 1);
        let job = Arc::new(WindowsJobGroup::create()?);
        let process_group = Arc::downgrade(&job);
        let (input_read, input_write) = pipe()?;
        let (output_read, output_write) = pipe()?;

        let mut console: HPCON = unsafe { zeroed() };
        let result = unsafe {
            (api.create)(
                unpack_coord(shared.size.load(Ordering::Relaxed)),
                raw(&input_read),
                raw(&output_write),
                0,
                &mut console,
            )
        };
        if result < 0 {
            return Err(io::Error::other(format!(
                "CreatePseudoConsole failed with HRESULT 0x{:08X}",
                result as u32
            )));
        }

        let mut owner = SessionOwner {
            initial_size,
            shared: Arc::clone(&shared),
            job: Some(job),
            process: None,
            console: Some(PseudoConsole {
                handle: console,
                api,
            }),
            output: Some(output_read),
            reader: None,
            writer: None,
        };

        let attributes = Attributes::new(console)?;
        let mut startup: STARTUPINFOEXW = unsafe { zeroed() };
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        // Null standard handles let console attachment populate them instead of copying
        // redirected stdio pipes from the host process.
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.lpAttributeList = attributes.pointer();
        let mut info: PROCESS_INFORMATION = unsafe { zeroed() };
        let created = unsafe {
            CreateProcessW(
                null(),
                command.as_mut_ptr(),
                null(),
                null(),
                0,
                CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                environment.as_ptr().cast(),
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        };
        let create_error = (created == 0).then(io::Error::last_os_error);
        // ConPTY keeps its own copies. Local copies would hide EOF from the reader.
        drop(input_read);
        drop(output_write);
        if let Some(error) = create_error {
            return Err(error);
        }

        owner.process = Some(unsafe { OwnedHandle::from_raw_handle(info.hProcess) });
        let primary_thread = unsafe { OwnedHandle::from_raw_handle(info.hThread) };
        owner
            .job
            .as_ref()
            .expect("job initialized")
            .assign_process(info.hProcess)?;

        let (ready, ready_rx) = mpsc::sync_channel(2);
        let output = owner.output.take().expect("output pipe initialized");
        let output_events = events.clone();
        let output_shared = Arc::clone(&shared);
        let reader_ready = ready.clone();
        owner.reader = Some(
            thread::Builder::new()
                .name("kettu-conpty-output".into())
                .spawn(move || {
                    let _ = reader_ready.send(());
                    read_output(output, output_events, &output_shared);
                    output_shared.stop();
                })?,
        );
        let input_shared = Arc::clone(&shared);
        owner.writer = Some(
            thread::Builder::new()
                .name("kettu-conpty-input".into())
                .spawn(move || {
                    let _ = ready.send(());
                    write_input(input_write, input_rx, &input_shared);
                    input_shared.stop();
                })?,
        );

        for _ in 0..2 {
            ready_rx.recv_timeout(IO_TIMEOUT).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for ConPTY I/O workers",
                )
            })?;
        }

        let (started, started_rx) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("kettu-conpty-session".into())
            .spawn(move || {
                if owner.shared.stopped() {
                    let _ = started.send(Err(io::Error::other(
                        "ConPTY I/O closed during session startup",
                    )));
                    return;
                }
                if unsafe { ResumeThread(raw(&primary_thread)) } == u32::MAX {
                    let _ = started.send(Err(io::Error::last_os_error()));
                    return;
                }
                drop(primary_thread);
                if started.send(Ok(())).is_err() {
                    return;
                }
                let code = owner.wait();
                owner.shutdown();
                if let Some(code) = code {
                    send_exit(&events, code as i32);
                }
            })?;

        match started_rx.recv_timeout(IO_TIMEOUT) {
            Ok(Ok(())) => Ok((
                Self {
                    pid: info.dwProcessId,
                    job: process_group,
                    shared,
                },
                receiver,
            )),
            Ok(Err(error)) => Err(error),
            Err(_) => {
                shared.stop();
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for ConPTY child startup",
                ))
            }
        }
    }

    pub fn has_children(&self) -> bool {
        self.job.upgrade().is_some_and(|group| group.has_children())
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Enqueues the whole write without truncation. Returns `false` if closed, empty, or full.
    pub fn write(&self, data: Vec<u8>) -> bool {
        !self.shared.stopped()
            && !data.is_empty()
            && self.shared.input.try_send(data.into_boxed_slice()).is_ok()
    }

    pub fn resize(&self, size: PtySize) {
        if !self.shared.stopped() {
            self.shared.size.store(pack_size(size), Ordering::Release);
            self.shared.wake.signal();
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
    initial_size: u32,
    shared: Arc<Shared>,
    job: Option<Arc<WindowsJobGroup>>,
    process: Option<OwnedHandle>,
    console: Option<PseudoConsole>,
    output: Option<OwnedHandle>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
}

impl SessionOwner {
    fn wait(&mut self) -> Option<u32> {
        let process = raw(self.process.as_ref().expect("process initialized"));
        let wake = self.shared.wake.handle();
        let handles = [process, wake];
        let mut size = self.initial_size;
        loop {
            // The longest sleep is one write timeout. A write starting mid-wait
            // needs only the remainder on the next pass, with no wake per keystroke.
            let wait = self.shared.write_wait(self.shared.epoch.elapsed());
            if self.reader.as_ref().is_some_and(JoinHandle::is_finished)
                || self.writer.as_ref().is_some_and(JoinHandle::is_finished)
                || wait.is_zero()
            {
                self.shared.stop();
            }

            if self.shared.stopped() {
                self.kill();
                if unsafe { WaitForSingleObject(process, IO_TIMEOUT.as_millis() as u32) }
                    != WAIT_OBJECT_0
                {
                    return None;
                }
                break;
            }
            match unsafe {
                WaitForMultipleObjects(
                    handles.len() as u32,
                    handles.as_ptr(),
                    0,
                    wait.as_millis().max(1) as u32,
                )
            } {
                WAIT_OBJECT_0 => break,
                wait_result if wait_result == WAIT_OBJECT_0 + 1 => self.shared.wake.reset(),
                WAIT_TIMEOUT => continue,
                _ => return None,
            }
            let next = self.shared.size.load(Ordering::Acquire);
            if next != size && !self.shared.stopped() {
                let console = self.console.as_ref().expect("console active");
                let result = unsafe { (console.api.resize)(console.handle, unpack_coord(next)) };
                if result < 0 {
                    self.shared.stop();
                }
                size = next;
            }
        }
        let mut code = 0;
        (unsafe { GetExitCodeProcess(process, &mut code) } != 0).then_some(code)
    }

    fn kill(&self) {
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
        if let Some(process) = &self.process
            && unsafe { WaitForSingleObject(raw(process), 0) } == WAIT_TIMEOUT
        {
            unsafe {
                let _ = TerminateProcess(raw(process), 1);
            }
        }
    }

    fn shutdown(&mut self) {
        self.shared.stop();
        self.kill();
        drop(self.job.take());
        // On startup failure there may be no reader to drain a closing ConPTY.
        drop(self.output.take());
        if let Some(writer) = &self.writer {
            unsafe {
                let _ = CancelSynchronousIo(writer.as_raw_handle());
            }
        }
        // Older Windows builds wait inside ClosePseudoConsole while output is unread,
        // so the output worker must stay alive and draining until after console closes.
        drop(self.console.take());
        finish_worker(self.writer.take(), Duration::ZERO);
        finish_worker(self.reader.take(), IO_TIMEOUT);
        drop(self.process.take());
    }
}

impl Drop for SessionOwner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn finish_worker(worker: Option<JoinHandle<()>>, drain: Duration) {
    if let Some(worker) = worker {
        let deadline = Instant::now() + drain;
        while !worker.is_finished() {
            if Instant::now() >= deadline {
                // Repeat to cover cancellation racing with entry into ReadFile/WriteFile.
                unsafe {
                    let _ = CancelSynchronousIo(worker.as_raw_handle());
                }
            }
            thread::sleep(POLL);
        }
        let _ = worker.join();
    }
}

fn write_input(pipe: OwnedHandle, input: mpsc::Receiver<Box<[u8]>>, shared: &Shared) {
    while !shared.stopped() {
        let Ok(data) = input.recv() else { break };
        let mut remaining = data.as_ref();
        while !remaining.is_empty() && !shared.stopped() {
            shared.write_started.store(
                shared.epoch.elapsed().as_millis() as u64 + 1,
                Ordering::Release,
            );
            let mut written = 0;
            let ok = unsafe {
                WriteFile(
                    raw(&pipe),
                    remaining.as_ptr(),
                    remaining.len().min(OUTPUT_CHUNK) as u32,
                    &mut written,
                    null_mut(),
                )
            };
            shared.write_started.store(0, Ordering::Release);
            if ok == 0 || written == 0 {
                return;
            }
            remaining = &remaining[written as usize..];
        }
    }
}

fn read_output(pipe: OwnedHandle, events: SyncSender<PtyEvent>, shared: &Shared) {
    let mut buffer = [0u8; OUTPUT_CHUNK];
    loop {
        let mut count = 0;
        if unsafe {
            ReadFile(
                raw(&pipe),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                &mut count,
                null_mut(),
            )
        } == 0
        {
            return;
        }
        if count == 0 {
            return;
        }
        let mut event = PtyEvent::Output(buffer[..count as usize].to_vec());
        let mut stopping = None;
        loop {
            match events.try_send(event) {
                Ok(()) => break,
                Err(TrySendError::Disconnected(_)) => return,
                Err(TrySendError::Full(pending)) => {
                    // Backpressure is normal while GPUI has paused a live tab.
                    if shared.stopped()
                        && stopping.get_or_insert_with(Instant::now).elapsed() >= IO_TIMEOUT
                    {
                        return;
                    }
                    event = pending;
                    thread::sleep(POLL);
                }
            }
        }
    }
}

type CreateConsole = unsafe extern "system" fn(COORD, HANDLE, HANDLE, u32, *mut HPCON) -> i32;
type ResizeConsole = unsafe extern "system" fn(HPCON, COORD) -> i32;
type CloseConsole = unsafe extern "system" fn(HPCON);

#[derive(Clone, Copy)]
struct ConsoleApi {
    create: CreateConsole,
    resize: ResizeConsole,
    close: CloseConsole,
}

impl ConsoleApi {
    fn load() -> io::Result<Self> {
        let unsupported = || {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows ConPTY API is not available on this OS version",
            )
        };
        let module = unsafe { GetModuleHandleW(wide(OsStr::new("kernel32.dll")).as_ptr()) };
        if module.is_null() {
            return Err(unsupported());
        }
        // kernel32 remains loaded for the process lifetime.
        unsafe {
            let create = GetProcAddress(module, c"CreatePseudoConsole".as_ptr().cast())
                .ok_or_else(unsupported)?;
            let resize = GetProcAddress(module, c"ResizePseudoConsole".as_ptr().cast())
                .ok_or_else(unsupported)?;
            let close = GetProcAddress(module, c"ClosePseudoConsole".as_ptr().cast())
                .ok_or_else(unsupported)?;
            Ok(Self {
                create: std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateConsole>(
                    create,
                ),
                resize: std::mem::transmute::<unsafe extern "system" fn() -> isize, ResizeConsole>(
                    resize,
                ),
                close: std::mem::transmute::<unsafe extern "system" fn() -> isize, CloseConsole>(
                    close,
                ),
            })
        }
    }
}

struct PseudoConsole {
    handle: HPCON,
    api: ConsoleApi,
}

impl Drop for PseudoConsole {
    fn drop(&mut self) {
        unsafe {
            (self.api.close)(self.handle);
        }
    }
}

struct Attributes(Vec<usize>);

impl Attributes {
    fn new(console: HPCON) -> io::Result<Self> {
        let mut bytes = 0;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
        }
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let pointer = storage.as_mut_ptr().cast();
        if unsafe { InitializeProcThreadAttributeList(pointer, 1, 0, &mut bytes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let attributes = Self(storage);
        if unsafe {
            UpdateProcThreadAttribute(
                attributes.pointer(),
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                console as *const c_void,
                size_of::<HPCON>(),
                null_mut(),
                null(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(attributes)
    }

    fn pointer(&self) -> *mut c_void {
        self.0.as_ptr().cast_mut().cast()
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.pointer());
        }
    }
}

fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write) = (null_mut(), null_mut());
    if unsafe { CreatePipe(&mut read, &mut write, null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe {
        (
            OwnedHandle::from_raw_handle(read),
            OwnedHandle::from_raw_handle(write),
        )
    })
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    handle.as_raw_handle()
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(Some(0)).collect()
}

fn unpack_coord(packed: u32) -> COORD {
    let (cols, rows) = unpack_size_pair(packed);
    COORD {
        X: cols as i16,
        Y: rows as i16,
    }
}

fn quote_argument(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '\n', '\r', '"']) {
        return argument.to_owned();
    }
    let mut quoted = String::from("\"");
    let mut slashes = 0;
    for character in argument.chars() {
        if character == '\\' {
            slashes += 1;
        } else {
            quoted.extend(std::iter::repeat_n(
                '\\',
                if character == '"' {
                    slashes * 2 + 1
                } else {
                    slashes
                },
            ));
            slashes = 0;
            quoted.push(character);
        }
    }
    quoted.extend(std::iter::repeat_n('\\', slashes * 2));
    quoted.push('"');
    quoted
}

fn compare_names(left: &[u16], right: &[u16]) -> CmpOrdering {
    unsafe { CompareStringOrdinal(left.as_ptr(), -1, right.as_ptr(), -1, 1) }.cmp(&CSTR_EQUAL)
}

/// Builds a sorted UTF-16 environment block strictly from caller-supplied entries.
///
/// Host environment variables are never inherited, and an empty map encodes as an
/// explicit double-NUL block rather than a NULL pointer.
fn environment_block(env: &BTreeMap<String, String>) -> io::Result<Vec<u16>> {
    validate_env(env)?;
    let mut entries: Vec<(Vec<u16>, Vec<u16>)> = Vec::with_capacity(env.len());
    for (name, value) in env {
        let wide_name = wide(OsStr::new(name));
        entries.retain(|(existing, _)| compare_names(existing, &wide_name) != CmpOrdering::Equal);
        entries.push((wide_name, wide(OsStr::new(value))));
    }
    if entries.is_empty() {
        return Ok(vec![0, 0]);
    }
    entries.sort_by(|left, right| compare_names(&left.0, &right.0));
    let mut block = Vec::new();
    for (name, value) in entries {
        block.extend_from_slice(&name[..name.len() - 1]);
        block.push('=' as u16);
        block.extend(value);
    }
    block.push(0);
    Ok(block)
}

fn working_directory(requested: &Path) -> io::Result<Vec<u16>> {
    let directory = validate_cwd(requested)?;
    Ok(wide(directory.as_os_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input_session(capacity: usize) -> (PtySession, mpsc::Receiver<Box<[u8]>>) {
        let (input, receiver) = mpsc::sync_channel(capacity);
        (
            PtySession {
                pid: 0,
                job: std::sync::Weak::new(),
                shared: Arc::new(Shared {
                    input,
                    stopped: AtomicBool::new(false),
                    size: AtomicU32::new(0),
                    write_started: AtomicU64::new(0),
                    epoch: Instant::now(),
                    wake: WakeEvent::new().unwrap(),
                }),
            },
            receiver,
        )
    }

    #[test]
    fn stop_wakes_the_idle_writer_once_and_never_waits_for_queue_space() {
        let (session, receiver) = input_session(1);
        session.terminate();
        assert!(receiver.try_recv().unwrap().is_empty());
        session.terminate();
        assert!(receiver.try_recv().is_err());

        let (session, receiver) = input_session(1);
        assert!(session.write(vec![b'x']));
        session.terminate();
        assert_eq!(receiver.try_recv().unwrap().as_ref(), b"x");
        assert!(!session.write(vec![b'y']));
    }

    #[test]
    fn watchdog_waits_only_until_the_current_write_deadline() {
        let (session, _receiver) = input_session(1);
        let shared = &session.shared;
        assert_eq!(shared.write_wait(IO_TIMEOUT), IO_TIMEOUT);
        let offset = Duration::from_millis(250);
        shared
            .write_started
            .store(offset.as_millis() as u64 + 1, Ordering::Release);
        assert_eq!(shared.write_wait(IO_TIMEOUT), offset);
        assert_eq!(shared.write_wait(IO_TIMEOUT + offset), Duration::ZERO);
        shared.write_started.store(0, Ordering::Release);
        assert_eq!(shared.write_wait(IO_TIMEOUT + offset), IO_TIMEOUT);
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
    fn arguments_follow_windows_backslash_and_quote_rules() {
        for (argument, expected) in [
            ("", "\"\""),
            ("plain", "plain"),
            ("a b", "\"a b\""),
            ("a\tb", "\"a\tb\""),
            ("a\"b", "\"a\\\"b\""),
            ("a\\\"b", "\"a\\\\\\\"b\""),
            ("C:\\plain\\", "C:\\plain\\"),
            (
                "C:\\\u{542b} \u{7a7a}\u{683c}\\",
                "\"C:\\\u{542b} \u{7a7a}\u{683c}\\\\\"",
            ),
            ("a b\\\\", "\"a b\\\\\\\\\""),
        ] {
            assert_eq!(quote_argument(argument), expected, "{argument:?}");
        }
    }

    #[test]
    fn environment_block_uses_only_caller_env_and_never_inherits_host() {
        let empty = environment_block(&BTreeMap::new()).unwrap();
        assert_eq!(empty, vec![0, 0]);

        let block = environment_block(&BTreeMap::from([
            ("KETTU_CONPTY_CASE".into(), "old".into()),
            (
                "kettu_conpty_case".into(),
                "\u{4e2d}\u{6587}\\=value".into(),
            ),
            ("ONLY_THIS".into(), "1".into()),
        ]))
        .unwrap();
        assert_eq!(&block[block.len() - 2..], &[0, 0]);
        let entries: Vec<_> = block
            .split(|unit| *unit == 0)
            .filter(|entry| !entry.is_empty())
            .map(String::from_utf16_lossy)
            .collect();
        assert_eq!(
            entries,
            vec![
                "kettu_conpty_case=\u{4e2d}\u{6587}\\=value".to_owned(),
                "ONLY_THIS=1".to_owned(),
            ]
        );
    }

    #[test]
    fn spawn_fails_on_invalid_cwd_without_fallback() {
        let missing = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("no-such-conpty-cwd");
        let result = PtySession::spawn(
            "cmd.exe".into(),
            vec!["/c".into(), "exit".into(), "0".into()],
            missing,
            BTreeMap::new(),
            PtySize { cols: 80, rows: 24 },
        );
        assert!(result.is_err());
    }

    #[test]
    fn conpty_preserves_pre_exit_output_and_isolates_env() {
        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let cmd = PathBuf::from(&system_root).join("System32\\cmd.exe");
        let env = BTreeMap::from([
            ("SystemRoot".into(), system_root),
            ("KETTU_PTY_ONLY".into(), "isolated_ok_42".into()),
        ]);
        let (session, events) = PtySession::spawn(
            cmd.to_string_lossy().into_owned(),
            vec![
                "/d".into(),
                "/c".into(),
                "echo ONLY=%KETTU_PTY_ONLY% HOST=%OS%".into(),
            ],
            std::env::current_dir().unwrap(),
            env,
            PtySize {
                cols: 120,
                rows: 24,
            },
        )
        .expect("spawn cmd.exe in ConPTY");
        assert!(session.pid() > 0);

        let deadline = Instant::now() + Duration::from_secs(15);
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
        assert!(
            output.contains("ONLY=isolated_ok_42"),
            "missing caller env marker in output: {output:?}"
        );
        assert!(
            output.contains("HOST=%OS%"),
            "host OS env leaked into ConPTY child: {output:?}"
        );
    }

    // Keep the ConPTY readiness deadline independent of PowerShell startup on busy runners.
    #[test]
    #[ignore]
    fn conpty_spawn_descendant() {
        use std::io::Write;
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "pty::windows::tests::conpty_sleep", "--ignored"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn ConPTY descendant");
        println!("\nKETTU_DESCENDANT_{}_END", child.id());
        io::stdout().flush().unwrap();
        child.wait().unwrap();
    }

    #[test]
    #[ignore]
    fn conpty_sleep() {
        thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn termination_reports_real_exit_and_reaps_descendants() {
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        };

        let system_root = std::env::var("SystemRoot").expect("Windows system root");
        let (session, events) = PtySession::spawn(
            std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            vec![
                "--exact".into(),
                "pty::windows::tests::conpty_spawn_descendant".into(),
                "--ignored".into(),
                "--nocapture".into(),
            ],
            std::env::current_dir().unwrap(),
            BTreeMap::from([("SystemRoot".into(), system_root)]),
            PtySize {
                cols: 120,
                rows: 24,
            },
        )
        .expect("spawn test process in ConPTY");

        let root = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                session.pid(),
            )
        };
        assert!(!root.is_null());
        let root = unsafe { OwnedHandle::from_raw_handle(root) };

        let deadline = Instant::now() + Duration::from_secs(15);
        let mut output = String::new();
        let mut descendant_pid = None;
        while Instant::now() < deadline && descendant_pid.is_none() {
            match events.recv_timeout(Duration::from_millis(200)) {
                Ok(PtyEvent::Output(bytes)) => {
                    output.push_str(&String::from_utf8_lossy(&bytes));
                    if let Some((_, suffix)) = output.split_once("KETTU_DESCENDANT_")
                        && let Some((pid, _)) = suffix.split_once("_END")
                    {
                        descendant_pid = Some(pid.trim().parse::<u32>().unwrap());
                    }
                }
                Ok(PtyEvent::Exited(code)) => {
                    panic!(
                        "terminal exited before descendant marker, code {code}, output: {output:?}"
                    )
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("event channel closed before descendant marker, output: {output:?}")
                }
            }
        }
        let descendant_pid = descendant_pid.unwrap_or_else(|| {
            panic!("missing descendant marker through ConPTY, output: {output:?}")
        });
        let descendant = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, descendant_pid) };
        assert!(!descendant.is_null());
        let descendant = unsafe { OwnedHandle::from_raw_handle(descendant) };
        assert_eq!(
            unsafe { WaitForSingleObject(raw(&descendant), 0) },
            WAIT_TIMEOUT
        );

        session.terminate();
        let term_deadline = Instant::now() + Duration::from_secs(10);
        let mut reported = None;
        while Instant::now() < term_deadline {
            match events.recv_timeout(Duration::from_millis(200)) {
                Ok(PtyEvent::Output(_)) => {}
                Ok(PtyEvent::Exited(code)) => {
                    reported = Some(code);
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let reported = reported.expect("terminal exit event after terminate");
        let mut actual = 0;
        assert_ne!(unsafe { GetExitCodeProcess(raw(&root), &mut actual) }, 0);
        assert_eq!(reported as u32, actual);
        assert_eq!(
            unsafe { WaitForSingleObject(raw(&descendant), 5000) },
            WAIT_OBJECT_0
        );
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }
}
