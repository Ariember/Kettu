//! Real pseudo-terminal (PTY) sessions for Kettu's native host kernel.
//!
//! - Windows: ConPTY with Windows Job Object process-tree cleanup.
//! - Unix (Linux / macOS): POSIX PTY via `libc` with session/process-group cleanup.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::SyncSender;
use std::time::Duration;

/// Terminal grid dimensions in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    pub cols: u16,
    pub rows: u16,
}

/// Asynchronous events emitted by a running PTY session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PtyEvent {
    Output(Vec<u8>),
    Exited(i32),
}

pub(crate) const POLL: Duration = Duration::from_millis(20);
pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const OUTPUT_CHUNK: usize = 8192;
pub(crate) const OUTPUT_SLOTS: usize = 256;
pub(crate) const INPUT_SLOTS: usize = 256;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) mod windows_job;
#[cfg(windows)]
pub use windows::PtySession;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::PtySession;

#[cfg(not(any(windows, unix)))]
mod unsupported {
    use std::collections::BTreeMap;
    use std::io;
    use std::path::PathBuf;
    use std::sync::mpsc::Receiver;

    use super::{PtyEvent, PtySize};

    pub struct PtySession;

    impl PtySession {
        pub fn spawn(
            _file: String,
            _args: Vec<String>,
            _cwd: PathBuf,
            _env: BTreeMap<String, String>,
            _size: PtySize,
        ) -> io::Result<(Self, Receiver<PtyEvent>)> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "PTY sessions are not supported on this platform",
            ))
        }

        pub fn pid(&self) -> u32 {
            0
        }

        pub fn write(&self, _data: Vec<u8>) -> bool {
            false
        }

        pub fn resize(&self, _size: PtySize) {}

        pub fn terminate(&self) {}
    }

    impl Drop for PtySession {
        fn drop(&mut self) {
            self.terminate();
        }
    }
}

#[cfg(not(any(windows, unix)))]
pub use unsupported::PtySession;

pub(crate) fn pack_size(size: PtySize) -> u32 {
    u32::from(size.cols.clamp(1, i16::MAX as u16))
        | (u32::from(size.rows.clamp(1, i16::MAX as u16)) << 16)
}

pub(crate) fn unpack_size_pair(packed: u32) -> (u16, u16) {
    ((packed & 0xFFFF) as u16, (packed >> 16) as u16)
}

pub(crate) fn validate_env(env: &BTreeMap<String, String>) -> io::Result<()> {
    for (name, value) in env {
        if name.is_empty() || name.contains(['\0', '=']) || value.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid environment variable name or value",
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_cwd(cwd: &Path) -> io::Result<PathBuf> {
    if cwd.as_os_str().is_empty() || path_contains_nul(cwd) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "working directory is empty or contains a NUL character",
        ));
    }
    let metadata = std::fs::metadata(cwd)?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "working directory path is not a directory",
        ));
    }
    let absolute = std::path::absolute(cwd)?;
    if path_contains_nul(&absolute) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "resolved working directory contains a NUL character",
        ));
    }
    Ok(absolute)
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

/// Delivers the final `Exited` event after all pre-exit output has been queued.
///
/// The waiter has already released its OS resources. A paused consumer must
/// still receive the real exit code when it resumes. Dropping it unblocks send.
pub(crate) fn send_exit(events: &SyncSender<PtyEvent>, code: i32) {
    let _ = events.send(PtyEvent::Exited(code));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<PtySession>();
    }

    #[test]
    fn size_clamps_to_positive_console_coordinates() {
        for (cols, rows, expected_cols, expected_rows) in [
            (0, 0, 1, 1),
            (80, 24, 80, 24),
            (u16::MAX, u16::MAX, i16::MAX as u16, i16::MAX as u16),
        ] {
            let unpacked = unpack_size_pair(pack_size(PtySize { cols, rows }));
            assert_eq!(unpacked, (expected_cols, expected_rows));
        }
    }

    #[test]
    fn validate_env_rejects_injection_without_echoing_values() {
        for (name, value) in [
            ("", "secret-value"),
            ("bad=name", "secret-value"),
            ("bad\0name", "secret-value"),
            ("valid", "secret-value\0extra=1"),
        ] {
            let error = validate_env(&BTreeMap::from([(name.into(), value.into())])).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(!error.to_string().contains("secret-value"));
        }
    }

    #[test]
    fn validate_cwd_rejects_invalid_and_missing_paths_without_fallback() {
        assert_eq!(
            validate_cwd(Path::new("")).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            validate_cwd(Path::new("invalid\0directory"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        let missing = Path::new(env!("CARGO_MANIFEST_DIR")).join("no-such-pty-cwd");
        assert_eq!(
            validate_cwd(&missing).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );

        let file_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let err = validate_cwd(&file_path).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotADirectory);
    }
}
