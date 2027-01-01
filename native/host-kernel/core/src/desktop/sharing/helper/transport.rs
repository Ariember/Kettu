//! Platform-private local IPC listener and full-duplex stream transport for the
//! Tier 3 Remote Desktop helper PluginStreamBus.
//!
//! - Windows: exclusive first-instance (`FILE_FLAG_FIRST_PIPE_INSTANCE`, max 1 instance),
//!   local-only (`PIPE_REJECT_REMOTE_CLIENTS`), current-user-only DACL Named Pipe
//!   (`\\.\pipe\kettu-np-<random>`) using `FILE_FLAG_OVERLAPPED` for deadlock-free
//!   concurrent reads, writes, and immediate cancellation on shutdown.
//! - Unix: private `0700` directory + `0600` Unix Domain Socket with peer UID verification
//!   (`getpeereid` on macOS, `SO_PEERCRED` on Linux) and automatic file cleanup on drop.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReadStatus {
    Bytes(usize),
    TimedOut,
    Closed,
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::{null, null_mut};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};

    use super::super::super::fs_safe::random_hex;
    use super::ReadStatus;

    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;
    const PIPE_BUFFER_BYTES: u32 = 262_144;

    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER_CLASS: u32 = 1;
    const ACL_REVISION: u32 = 2;
    const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
    const GENERIC_ALL: u32 = 0x1000_0000;

    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    const ERROR_PIPE_CONNECTED: u32 = 535;
    const ERROR_IO_PENDING: u32 = 997;

    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 258;
    const INFINITE: u32 = 0xFFFF_FFFF;
    const WRITE_TIMEOUT_MS: u32 = 5_000;

    #[repr(C)]
    struct SecurityAttributes {
        n_length: u32,
        lp_security_descriptor: *mut c_void,
        b_inherit_handle: i32,
    }

    #[repr(C)]
    struct SidAndAttributes {
        sid: *mut c_void,
        attributes: u32,
    }

    #[repr(C)]
    struct TokenUser {
        user: SidAndAttributes,
    }

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: HANDLE,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> HANDLE;
        fn GetLastError() -> u32;
        fn CreateNamedPipeW(
            lp_name: *const u16,
            dw_open_mode: u32,
            dw_pipe_mode: u32,
            n_max_instances: u32,
            n_out_buffer_size: u32,
            n_in_buffer_size: u32,
            n_default_time_out: u32,
            lp_security_attributes: *const SecurityAttributes,
        ) -> HANDLE;
        fn ConnectNamedPipe(h_named_pipe: HANDLE, lp_overlapped: *mut Overlapped) -> i32;
        fn DisconnectNamedPipe(h_named_pipe: HANDLE) -> i32;
        fn CancelIoEx(h_file: HANDLE, lp_overlapped: *const Overlapped) -> i32;
        fn GetOverlappedResult(
            h_file: HANDLE,
            lp_overlapped: *const Overlapped,
            lp_number_of_bytes_transferred: *mut u32,
            b_wait: i32,
        ) -> i32;
        fn ReadFile(
            h_file: HANDLE,
            lp_buffer: *mut u8,
            n_number_of_bytes_to_read: u32,
            lp_number_of_bytes_read: *mut u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn WriteFile(
            h_file: HANDLE,
            lp_buffer: *const u8,
            n_number_of_bytes_to_write: u32,
            lp_number_of_bytes_written: *mut u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn CreateEventW(
            lp_event_attributes: *const c_void,
            b_manual_reset: i32,
            b_initial_state: i32,
            lp_name: *const u16,
        ) -> HANDLE;
        fn SetEvent(h_event: HANDLE) -> i32;
        fn ResetEvent(h_event: HANDLE) -> i32;
        fn WaitForMultipleObjects(
            n_count: u32,
            lp_handles: *const HANDLE,
            b_wait_all: i32,
            dw_milliseconds: u32,
        ) -> u32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(
            process_handle: HANDLE,
            desired_access: u32,
            token_handle: *mut HANDLE,
        ) -> i32;
        fn GetTokenInformation(
            token_handle: HANDLE,
            token_information_class: u32,
            token_information: *mut c_void,
            token_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
        fn IsValidSid(p_sid: *mut c_void) -> i32;
        fn GetLengthSid(p_sid: *mut c_void) -> u32;
        fn InitializeAcl(p_acl: *mut c_void, n_acl_length: u32, dw_acl_revision: u32) -> i32;
        fn AddAccessAllowedAce(
            p_acl: *mut c_void,
            dw_ace_revision: u32,
            access_mask: u32,
            p_sid: *mut c_void,
        ) -> i32;
        fn InitializeSecurityDescriptor(
            p_security_descriptor: *mut c_void,
            dw_revision: u32,
        ) -> i32;
        fn SetSecurityDescriptorOwner(
            p_security_descriptor: *mut c_void,
            p_owner: *mut c_void,
            b_owner_defaulted: i32,
        ) -> i32;
        fn SetSecurityDescriptorDacl(
            p_security_descriptor: *mut c_void,
            b_dacl_present: i32,
            p_dacl: *mut c_void,
            b_dacl_defaulted: i32,
        ) -> i32;
    }

    /// Owns all backing buffers for a current-user-only Windows `SECURITY_DESCRIPTOR`.
    /// Must remain alive for the duration of the `CreateNamedPipeW` call.
    struct CurrentUserSecurityDescriptor {
        _token_buf: Vec<u64>,
        _acl_buf: Vec<u32>,
        sd_buf: [u64; 8],
    }

    impl CurrentUserSecurityDescriptor {
        fn build() -> Result<Self, &'static str> {
            let mut raw_token: HANDLE = null_mut();
            // SAFETY: `GetCurrentProcess` returns a valid pseudo-handle; `raw_token` is writable.
            let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) };
            if ok == 0 || raw_token.is_null() {
                return Err("pipe_acl_failed");
            }
            // SAFETY: `raw_token` is a newly opened kernel handle owned exclusively here.
            let token = unsafe { OwnedHandle::from_raw_handle(raw_token) };

            let mut needed: u32 = 0;
            // SAFETY: Querying required buffer length with null buffer and zero length.
            let first_ok = unsafe {
                GetTokenInformation(
                    token.as_raw_handle(),
                    TOKEN_USER_CLASS,
                    null_mut(),
                    0,
                    &mut needed,
                )
            };
            // SAFETY: Reading thread-local Win32 error code immediately after API call.
            let err = unsafe { GetLastError() };
            if first_ok != 0
                || err != ERROR_INSUFFICIENT_BUFFER
                || (needed as usize) < size_of::<TokenUser>()
                || needed > 65_536
            {
                return Err("pipe_acl_failed");
            }

            let words = (needed as usize).div_ceil(size_of::<u64>());
            let mut token_buf = vec![0u64; words];
            let mut actual: u32 = 0;
            // SAFETY: `token_buf` has at least `needed` writable, 8-byte-aligned bytes.
            let got_info = unsafe {
                GetTokenInformation(
                    token.as_raw_handle(),
                    TOKEN_USER_CLASS,
                    token_buf.as_mut_ptr().cast(),
                    needed,
                    &mut actual,
                )
            };
            if got_info == 0 || (actual as usize) < size_of::<TokenUser>() {
                return Err("pipe_acl_failed");
            }

            // SAFETY: `token_buf` was populated with a valid `TOKEN_USER` structure by Windows.
            let sid = unsafe { (*(token_buf.as_ptr() as *const TokenUser)).user.sid };
            // SAFETY: `sid` points into `token_buf`; `IsValidSid` checks its structure.
            if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
                return Err("pipe_acl_failed");
            }
            // SAFETY: `sid` passed `IsValidSid`.
            let sid_len = unsafe { GetLengthSid(sid) };
            if !(8..=4_096).contains(&sid_len) {
                return Err("pipe_acl_failed");
            }

            // ACL header (8) + ACCESS_ALLOWED_ACE without SidStart (8) + sid_len, 4-byte aligned.
            let acl_bytes = (16usize + sid_len as usize + 3) & !3;
            if acl_bytes > u16::MAX as usize {
                return Err("pipe_acl_failed");
            }
            let mut acl_buf = vec![0u32; acl_bytes / 4];

            // SAFETY: `acl_buf` is 4-byte aligned and has exact length `acl_bytes`.
            if unsafe { InitializeAcl(acl_buf.as_mut_ptr().cast(), acl_bytes as u32, ACL_REVISION) }
                == 0
            {
                return Err("pipe_acl_failed");
            }
            // SAFETY: `acl_buf` is an initialized ACL with space for one ACE containing `sid`.
            if unsafe {
                AddAccessAllowedAce(acl_buf.as_mut_ptr().cast(), ACL_REVISION, GENERIC_ALL, sid)
            } == 0
            {
                return Err("pipe_acl_failed");
            }

            let mut sd_buf = [0u64; 8];
            // SAFETY: `sd_buf` is 64 bytes (>= 40-byte SECURITY_DESCRIPTOR) and 8-byte aligned.
            if unsafe {
                InitializeSecurityDescriptor(
                    sd_buf.as_mut_ptr().cast(),
                    SECURITY_DESCRIPTOR_REVISION,
                )
            } == 0
            {
                return Err("pipe_acl_failed");
            }
            // SAFETY: `sd_buf` is initialized and `sid` lives inside `token_buf` owned by `Self`.
            if unsafe { SetSecurityDescriptorOwner(sd_buf.as_mut_ptr().cast(), sid, 0) } == 0 {
                return Err("pipe_acl_failed");
            }
            // SAFETY: `sd_buf` is initialized and `acl_buf` lives inside `Self`.
            if unsafe {
                SetSecurityDescriptorDacl(
                    sd_buf.as_mut_ptr().cast(),
                    1,
                    acl_buf.as_mut_ptr().cast(),
                    0,
                )
            } == 0
            {
                return Err("pipe_acl_failed");
            }

            Ok(Self {
                _token_buf: token_buf,
                _acl_buf: acl_buf,
                sd_buf,
            })
        }

        fn as_mut_ptr(&mut self) -> *mut c_void {
            self.sd_buf.as_mut_ptr().cast()
        }
    }

    fn create_manual_event() -> Result<OwnedHandle, &'static str> {
        // SAFETY: Standard manual-reset unnamed event creation.
        let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
        if raw.is_null() {
            return Err("pipe_event_failed");
        }
        // SAFETY: `raw` is a valid non-null event handle owned exclusively here.
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }

    fn encode_wide_nul(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    pub(in super::super) struct LocalBusListener {
        socket_path: String,
        pipe: Arc<SharedPipe>,
    }

    pub(in super::super) struct StopSignal {
        pipe: Arc<SharedPipe>,
    }

    pub(in super::super) struct LocalReader {
        pipe: Arc<SharedPipe>,
        io_event: OwnedHandle,
    }

    pub(in super::super) struct LocalWriter {
        pipe: Arc<SharedPipe>,
        io_event: OwnedHandle,
    }

    struct SharedPipe {
        handle: OwnedHandle,
        stop_event: OwnedHandle,
        stopped: AtomicBool,
    }

    // SAFETY: `OwnedHandle` wraps kernel handles that are safe to access across threads
    // when each thread uses its own `OVERLAPPED` and event handle.
    unsafe impl Send for SharedPipe {}
    unsafe impl Sync for SharedPipe {}

    impl SharedPipe {
        fn raw_pipe(&self) -> HANDLE {
            self.handle.as_raw_handle()
        }

        fn raw_stop(&self) -> HANDLE {
            self.stop_event.as_raw_handle()
        }

        fn is_stopped(&self) -> bool {
            self.stopped.load(Ordering::Acquire)
        }

        fn signal_stop(&self) {
            self.stopped.store(true, Ordering::Release);
            // SAFETY: `stop_event` is a valid event handle alive for the lifetime of `SharedPipe`.
            unsafe {
                let _ = SetEvent(self.stop_event.as_raw_handle());
            }
        }
    }

    impl LocalBusListener {
        pub(in super::super) fn bind_random() -> Result<Self, &'static str> {
            let suffix = random_hex(12).map_err(|_| "pipe_name_failed")?;
            let path = format!(r"\\.\pipe\kettu-np-{suffix}");
            Self::bind_exact(&path)
        }

        pub(in super::super) fn bind_exact(pipe_path: &str) -> Result<Self, &'static str> {
            if !pipe_path.starts_with(r"\\.\pipe\kettu-np-") {
                return Err("invalid_pipe_path");
            }
            let mut sd = CurrentUserSecurityDescriptor::build()?;
            let sa = SecurityAttributes {
                n_length: size_of::<SecurityAttributes>() as u32,
                lp_security_descriptor: sd.as_mut_ptr(),
                b_inherit_handle: 0,
            };
            let wide = encode_wide_nul(pipe_path);
            let open_mode =
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED;
            let pipe_mode =
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
            // SAFETY: `wide` is NUL-terminated UTF-16 and `sd` outlives `CreateNamedPipeW`.
            let raw = unsafe {
                CreateNamedPipeW(
                    wide.as_ptr(),
                    open_mode,
                    pipe_mode,
                    1,
                    PIPE_BUFFER_BYTES,
                    PIPE_BUFFER_BYTES,
                    0,
                    &sa,
                )
            };
            if raw == INVALID_HANDLE_VALUE || raw.is_null() {
                return Err("pipe_bind_failed");
            }
            // SAFETY: `raw` is a newly created valid named pipe handle owned exclusively here.
            let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
            let stop_event = create_manual_event()?;
            Ok(Self {
                socket_path: pipe_path.to_owned(),
                pipe: Arc::new(SharedPipe {
                    handle,
                    stop_event,
                    stopped: AtomicBool::new(false),
                }),
            })
        }

        pub(in super::super) fn socket_path(&self) -> &str {
            &self.socket_path
        }

        pub(in super::super) fn stop_signal(&self) -> StopSignal {
            StopSignal {
                pipe: Arc::clone(&self.pipe),
            }
        }

        /// Waits for one local client connection on the exclusive pipe instance.
        /// Returns `Ok(None)` when stop is signaled before a client connects.
        pub(in super::super) fn accept(
            &mut self,
        ) -> Result<Option<(LocalReader, LocalWriter)>, &'static str> {
            if self.pipe.is_stopped() {
                return Ok(None);
            }
            let io_event = create_manual_event()?;
            let mut ov: Overlapped = unsafe { zeroed() };
            ov.h_event = io_event.as_raw_handle();

            // SAFETY: `ov` stays pinned on the stack until the overlapped operation completes
            // or is cancelled and drained via `GetOverlappedResult(..., 1)`.
            let ok = unsafe { ConnectNamedPipe(self.pipe.raw_pipe(), &mut ov) };
            if ok == 0 {
                // SAFETY: Reading thread-local Win32 error code immediately after API call.
                let err = unsafe { GetLastError() };
                if err == ERROR_PIPE_CONNECTED {
                    // Client connected before ConnectNamedPipe ran.
                } else if err == ERROR_IO_PENDING {
                    let handles = [io_event.as_raw_handle(), self.pipe.raw_stop()];
                    // SAFETY: Both event handles remain valid for the duration of the wait.
                    let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                    let mut transferred: u32 = 0;
                    if wait == WAIT_OBJECT_0 {
                        // SAFETY: Overlapped operation completed; `ov` is still valid.
                        let res = unsafe {
                            GetOverlappedResult(self.pipe.raw_pipe(), &ov, &mut transferred, 0)
                        };
                        if res == 0 {
                            return Err("pipe_accept_failed");
                        }
                    } else {
                        // SAFETY: Cancel pending `ov` and wait for kernel release before returning.
                        unsafe {
                            let _ = CancelIoEx(self.pipe.raw_pipe(), &ov);
                            let _ =
                                GetOverlappedResult(self.pipe.raw_pipe(), &ov, &mut transferred, 1);
                        }
                        return Ok(None);
                    }
                } else {
                    return Err("pipe_accept_failed");
                }
            }

            if self.pipe.is_stopped() {
                self.disconnect_current();
                return Ok(None);
            }

            let read_event = create_manual_event()?;
            let write_event = create_manual_event()?;
            Ok(Some((
                LocalReader {
                    pipe: Arc::clone(&self.pipe),
                    io_event: read_event,
                },
                LocalWriter {
                    pipe: Arc::clone(&self.pipe),
                    io_event: write_event,
                },
            )))
        }

        /// Disconnects an unauthenticated client so the single exclusive instance can
        /// accept another attempt (up to `MAX_AUTH_FAILURES`).
        pub(in super::super) fn disconnect_current(&mut self) {
            // SAFETY: Pipe handle is valid; disconnecting an unauthenticated client is safe
            // because no writer thread has been spawned yet.
            unsafe {
                let _ = DisconnectNamedPipe(self.pipe.raw_pipe());
            }
        }
        /// No-op on Windows: `nMaxInstances = 1` prevents any second client from connecting
        /// once the single authenticated helper owns the pipe instance.
        pub(in super::super) fn close_listening(&mut self) {}
    }

    impl StopSignal {
        pub(in super::super) fn signal(&self) {
            self.pipe.signal_stop();
        }
    }

    impl LocalReader {
        pub(in super::super) fn read_chunk(
            &mut self,
            buf: &mut [u8],
            timeout: Option<Duration>,
        ) -> ReadStatus {
            if self.pipe.is_stopped() || buf.is_empty() {
                return ReadStatus::Closed;
            }
            // SAFETY: `io_event` is owned exclusively by this reader.
            unsafe {
                let _ = ResetEvent(self.io_event.as_raw_handle());
            }
            let mut ov: Overlapped = unsafe { zeroed() };
            ov.h_event = self.io_event.as_raw_handle();
            let to_read = buf.len().min(u32::MAX as usize) as u32;
            let mut read_bytes: u32 = 0;

            // SAFETY: `buf` and `ov` stay valid on stack until completed or cancelled + awaited.
            let ok = unsafe {
                ReadFile(
                    self.pipe.raw_pipe(),
                    buf.as_mut_ptr(),
                    to_read,
                    &mut read_bytes,
                    &mut ov,
                )
            };
            if ok != 0 {
                return if read_bytes == 0 {
                    ReadStatus::Closed
                } else {
                    ReadStatus::Bytes(read_bytes as usize)
                };
            }
            // SAFETY: Reading thread-local Win32 error code immediately after API call.
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return ReadStatus::Closed;
            }

            let wait_ms = timeout
                .map(|d| d.as_millis().min((u32::MAX - 1) as u128) as u32)
                .unwrap_or(INFINITE);
            let handles = [self.io_event.as_raw_handle(), self.pipe.raw_stop()];
            // SAFETY: Both event handles remain valid during the wait.
            let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, wait_ms) };
            match wait {
                WAIT_OBJECT_0 => {
                    // SAFETY: Event signaled completion; retrieve transferred count.
                    let res = unsafe {
                        GetOverlappedResult(self.pipe.raw_pipe(), &ov, &mut read_bytes, 0)
                    };
                    if res == 0 || read_bytes == 0 {
                        ReadStatus::Closed
                    } else {
                        ReadStatus::Bytes(read_bytes as usize)
                    }
                }
                WAIT_TIMEOUT => {
                    // SAFETY: Cancel pending read and await kernel release of `ov` and `buf`.
                    let res = unsafe {
                        let _ = CancelIoEx(self.pipe.raw_pipe(), &ov);
                        GetOverlappedResult(self.pipe.raw_pipe(), &ov, &mut read_bytes, 1)
                    };
                    if res != 0 && read_bytes > 0 {
                        ReadStatus::Bytes(read_bytes as usize)
                    } else if self.pipe.is_stopped() {
                        ReadStatus::Closed
                    } else {
                        ReadStatus::TimedOut
                    }
                }
                _ => {
                    // Stop signaled or wait error: cancel and await release before returning.
                    // SAFETY: `ov` and `buf` remain alive until `GetOverlappedResult(..., 1)` returns.
                    unsafe {
                        let _ = CancelIoEx(self.pipe.raw_pipe(), &ov);
                        let _ = GetOverlappedResult(self.pipe.raw_pipe(), &ov, &mut read_bytes, 1);
                    }
                    ReadStatus::Closed
                }
            }
        }
    }

    impl LocalWriter {
        pub(in super::super) fn write_all(&mut self, mut bytes: &[u8]) -> Result<(), &'static str> {
            while !bytes.is_empty() {
                if self.pipe.is_stopped() {
                    return Err("pipe_closed");
                }
                // SAFETY: `io_event` is owned exclusively by this writer.
                unsafe {
                    let _ = ResetEvent(self.io_event.as_raw_handle());
                }
                let mut ov: Overlapped = unsafe { zeroed() };
                ov.h_event = self.io_event.as_raw_handle();
                let to_write = bytes.len().min(PIPE_BUFFER_BYTES as usize) as u32;
                let mut written: u32 = 0;

                // SAFETY: `bytes` and `ov` stay alive until completed or cancelled + awaited.
                let ok = unsafe {
                    WriteFile(
                        self.pipe.raw_pipe(),
                        bytes.as_ptr(),
                        to_write,
                        &mut written,
                        &mut ov,
                    )
                };
                if ok == 0 {
                    // SAFETY: Reading thread-local Win32 error code immediately after API call.
                    let err = unsafe { GetLastError() };
                    if err != ERROR_IO_PENDING {
                        return Err("pipe_write_failed");
                    }
                    let handles = [self.io_event.as_raw_handle(), self.pipe.raw_stop()];
                    // SAFETY: Both event handles remain valid during the wait.
                    let wait =
                        unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, WRITE_TIMEOUT_MS) };
                    if wait == WAIT_OBJECT_0 {
                        // SAFETY: Event signaled completion; retrieve transferred byte count.
                        let res = unsafe {
                            GetOverlappedResult(self.pipe.raw_pipe(), &ov, &mut written, 0)
                        };
                        if res == 0 {
                            return Err("pipe_write_failed");
                        }
                    } else {
                        // SAFETY: Cancel pending write and await kernel release of `ov` and `bytes`.
                        unsafe {
                            let _ = CancelIoEx(self.pipe.raw_pipe(), &ov);
                            let _ = GetOverlappedResult(self.pipe.raw_pipe(), &ov, &mut written, 1);
                        }
                        return Err("pipe_write_timeout");
                    }
                }
                if written == 0 {
                    return Err("pipe_write_failed");
                }
                bytes = &bytes[written as usize..];
            }
            Ok(())
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::fs::{self, DirBuilder};
    use std::io::{ErrorKind, Read, Write};
    use std::net::Shutdown;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use super::super::super::fs_safe::random_hex;
    use super::ReadStatus;

    const MAX_UNIX_SOCKET_PATH_BYTES: usize = 100;
    const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(10);
    const READ_POLL_INTERVAL: Duration = Duration::from_millis(50);
    const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

    struct SharedUnixStop {
        stopped: AtomicBool,
        active_stream: Mutex<Option<UnixStream>>,
    }

    impl SharedUnixStop {
        fn new() -> Self {
            Self {
                stopped: AtomicBool::new(false),
                active_stream: Mutex::new(None),
            }
        }

        fn is_stopped(&self) -> bool {
            self.stopped.load(Ordering::Acquire)
        }

        fn set_active(&self, stream: Option<UnixStream>) {
            if let Ok(mut guard) = self.active_stream.lock() {
                *guard = stream;
            }
        }

        fn signal(&self) {
            self.stopped.store(true, Ordering::Release);
            if let Ok(mut guard) = self.active_stream.lock()
                && let Some(stream) = guard.take()
            {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
    }

    pub(in super::super) struct LocalBusListener {
        socket_path: String,
        socket_file: PathBuf,
        owned_dir: Option<PathBuf>,
        listener: Option<UnixListener>,
        stop: Arc<SharedUnixStop>,
    }

    pub(in super::super) struct StopSignal {
        stop: Arc<SharedUnixStop>,
    }

    pub(in super::super) struct LocalReader {
        stream: UnixStream,
        stop: Arc<SharedUnixStop>,
    }

    pub(in super::super) struct LocalWriter {
        stream: UnixStream,
        stop: Arc<SharedUnixStop>,
    }

    fn verify_peer_same_uid(stream: &UnixStream) -> bool {
        let fd = stream.as_raw_fd();
        // SAFETY: `geteuid` is always safe to call.
        let my_uid = unsafe { libc::geteuid() };

        #[cfg(target_os = "macos")]
        {
            let mut euid: libc::uid_t = 0;
            let mut egid: libc::gid_t = 0;
            // SAFETY: `fd` is a valid open Unix stream socket and output pointers are writable.
            let rc = unsafe { libc::getpeereid(fd, &mut euid, &mut egid) };
            rc == 0 && euid == my_uid
        }

        #[cfg(target_os = "linux")]
        {
            let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            // SAFETY: `fd` is a valid Unix stream socket and `cred` is writable stack memory.
            let rc = unsafe {
                libc::getsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_PEERCRED,
                    (&mut cred as *mut libc::ucred).cast(),
                    &mut len,
                )
            };
            rc == 0 && len as usize == std::mem::size_of::<libc::ucred>() && cred.uid == my_uid
        }

        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = (fd, my_uid);
            true
        }
    }

    impl LocalBusListener {
        pub(in super::super) fn bind_random() -> Result<Self, &'static str> {
            let suffix = random_hex(12).map_err(|_| "socket_name_failed")?;
            let dir_candidate = std::env::temp_dir().join(format!("kettu-np-{}", &suffix[..12]));
            let file_candidate = dir_candidate.join("s.sock");

            let (socket_file, owned_dir) = if file_candidate
                .to_str()
                .is_some_and(|s| s.len() <= MAX_UNIX_SOCKET_PATH_BYTES)
            {
                let mut builder = DirBuilder::new();
                builder.mode(0o700);
                builder
                    .create(&dir_candidate)
                    .map_err(|_| "socket_dir_failed")?;
                fs::set_permissions(&dir_candidate, fs::Permissions::from_mode(0o700))
                    .map_err(|_| "socket_dir_failed")?;
                (file_candidate, Some(dir_candidate))
            } else {
                let fallback = PathBuf::from(format!("/tmp/knp-{}.sock", &suffix[..16]));
                let _ = fs::remove_file(&fallback);
                (fallback, None)
            };

            let socket_path = socket_file
                .to_str()
                .ok_or("invalid_socket_path")?
                .to_owned();
            let listener = match UnixListener::bind(&socket_file) {
                Ok(l) => l,
                Err(_) => {
                    if let Some(dir) = &owned_dir {
                        let _ = fs::remove_dir_all(dir);
                    }
                    return Err("socket_bind_failed");
                }
            };
            if fs::set_permissions(&socket_file, fs::Permissions::from_mode(0o600)).is_err()
                || listener.set_nonblocking(true).is_err()
            {
                drop(listener);
                let _ = fs::remove_file(&socket_file);
                if let Some(dir) = &owned_dir {
                    let _ = fs::remove_dir_all(dir);
                }
                return Err("socket_bind_failed");
            }

            Ok(Self {
                socket_path,
                socket_file,
                owned_dir,
                listener: Some(listener),
                stop: Arc::new(SharedUnixStop::new()),
            })
        }

        pub(in super::super) fn socket_path(&self) -> &str {
            &self.socket_path
        }

        pub(in super::super) fn stop_signal(&self) -> StopSignal {
            StopSignal {
                stop: Arc::clone(&self.stop),
            }
        }

        pub(in super::super) fn accept(
            &mut self,
        ) -> Result<Option<(LocalReader, LocalWriter)>, &'static str> {
            let Some(listener) = self.listener.as_ref() else {
                return Ok(None);
            };
            loop {
                if self.stop.is_stopped() {
                    return Ok(None);
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        if !verify_peer_same_uid(&stream) {
                            let _ = stream.shutdown(Shutdown::Both);
                            continue;
                        }
                        if stream.set_nonblocking(false).is_err()
                            || stream.set_write_timeout(Some(WRITE_TIMEOUT)).is_err()
                        {
                            let _ = stream.shutdown(Shutdown::Both);
                            continue;
                        }
                        let Ok(writer_stream) = stream.try_clone() else {
                            let _ = stream.shutdown(Shutdown::Both);
                            return Err("socket_clone_failed");
                        };
                        let Ok(stop_stream) = stream.try_clone() else {
                            let _ = stream.shutdown(Shutdown::Both);
                            return Err("socket_clone_failed");
                        };
                        self.stop.set_active(Some(stop_stream));
                        return Ok(Some((
                            LocalReader {
                                stream,
                                stop: Arc::clone(&self.stop),
                            },
                            LocalWriter {
                                stream: writer_stream,
                                stop: Arc::clone(&self.stop),
                            },
                        )));
                    }
                    Err(err) if err.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(ACCEPT_POLL_INTERVAL);
                    }
                    Err(_) => return Err("socket_accept_failed"),
                }
            }
        }

        pub(in super::super) fn disconnect_current(&mut self) {
            self.stop.set_active(None);
        }

        /// Stops listening and removes the socket file from disk once the single
        /// authorized helper has authenticated.
        pub(in super::super) fn close_listening(&mut self) {
            self.listener = None;
            let _ = fs::remove_file(&self.socket_file);
            if let Some(dir) = self.owned_dir.take() {
                let _ = fs::remove_dir_all(dir);
            }
        }
    }

    impl Drop for LocalBusListener {
        fn drop(&mut self) {
            self.close_listening();
        }
    }

    impl StopSignal {
        pub(in super::super) fn signal(&self) {
            self.stop.signal();
        }
    }

    impl LocalReader {
        pub(in super::super) fn read_chunk(
            &mut self,
            buf: &mut [u8],
            timeout: Option<Duration>,
        ) -> ReadStatus {
            if self.stop.is_stopped() || buf.is_empty() {
                return ReadStatus::Closed;
            }
            let deadline = timeout.map(|d| Instant::now() + d);
            loop {
                if self.stop.is_stopped() {
                    return ReadStatus::Closed;
                }
                let slice_timeout = match deadline {
                    Some(end) => {
                        let now = Instant::now();
                        if now >= end {
                            return ReadStatus::TimedOut;
                        }
                        end.saturating_duration_since(now).min(READ_POLL_INTERVAL)
                    }
                    None => READ_POLL_INTERVAL,
                };
                if self.stream.set_read_timeout(Some(slice_timeout)).is_err() {
                    return ReadStatus::Closed;
                }
                match self.stream.read(buf) {
                    Ok(0) => return ReadStatus::Closed,
                    Ok(n) => return ReadStatus::Bytes(n),
                    Err(err)
                        if matches!(
                            err.kind(),
                            ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => return ReadStatus::Closed,
                }
            }
        }
    }

    impl LocalWriter {
        pub(in super::super) fn write_all(&mut self, bytes: &[u8]) -> Result<(), &'static str> {
            if self.stop.is_stopped() {
                return Err("socket_closed");
            }
            self.stream
                .write_all(bytes)
                .map_err(|_| "socket_write_failed")
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod platform {
    use std::time::Duration;

    use super::ReadStatus;

    pub(in super::super) struct LocalBusListener;
    pub(in super::super) struct StopSignal;
    pub(in super::super) struct LocalReader;
    pub(in super::super) struct LocalWriter;

    impl LocalBusListener {
        pub(in super::super) fn bind_random() -> Result<Self, &'static str> {
            Err("unsupported_platform")
        }

        pub(in super::super) fn socket_path(&self) -> &str {
            ""
        }

        pub(in super::super) fn stop_signal(&self) -> StopSignal {
            StopSignal
        }

        pub(in super::super) fn accept(
            &mut self,
        ) -> Result<Option<(LocalReader, LocalWriter)>, &'static str> {
            Ok(None)
        }

        pub(in super::super) fn disconnect_current(&mut self) {}

        pub(in super::super) fn close_listening(&mut self) {}
    }

    impl StopSignal {
        pub(in super::super) fn signal(&self) {}
    }

    impl LocalReader {
        pub(in super::super) fn read_chunk(
            &mut self,
            _buf: &mut [u8],
            _timeout: Option<Duration>,
        ) -> ReadStatus {
            ReadStatus::Closed
        }
    }

    impl LocalWriter {
        pub(in super::super) fn write_all(&mut self, _bytes: &[u8]) -> Result<(), &'static str> {
            Err("unsupported_platform")
        }
    }
}

pub(super) use platform::{LocalBusListener, LocalReader, LocalWriter, StopSignal};
