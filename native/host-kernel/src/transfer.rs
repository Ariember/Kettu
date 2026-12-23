//! Native host-kernel primitives for remote large file chunked transfers.
//!
//! Provides non-blocking file range downloads, sequential SHA-256 hashing,
//! temporary upload file writers, atomic collision-safe part finalization,
//! and bounded incoming byte-stream reassembly. All filesystem I/O and hashing
//! execute on Tokio's blocking worker pool so the Node.js event loop never
//! blocks, and error messages omit file paths and payload bytes.

mod assembler;
mod download;
mod inbox;
mod upload;

use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use napi::Status;
use napi::bindgen_prelude::Error;

use crate::file_io::platform::os_error_code;
use crate::host_paths::strip_windows_prefix;

pub use assembler::NativeByteAssembler;
pub use download::{NativeDownloadOpenOptions, NativeTransferReader, transfer_open_download_file};
pub use inbox::*;
pub use upload::{
    NativeCommitResult, NativePartWriterOptions, NativeTransferFinishResult, NativeTransferWriter,
    transfer_clear_uploads, transfer_open_part_writer, transfer_open_upload_temp,
};

pub(crate) const DEFAULT_CHUNK_BYTES: usize = 64 * 1024;
pub(crate) const MAX_CHUNK_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_ASSEMBLER_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_UPLOAD_READ_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_SAFE_JS_INT_F64: f64 = 9_007_199_254_740_991.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TransferError {
    InvalidArg(&'static str),
    OutsideProject,
    RealpathMismatch,
    NotFound,
    Forbidden,
    IsDirectory,
    NotFile,
    OffsetExceedsSize,
    EndedEarly {
        sent: u64,
        expected: u64,
    },
    SizeOverflow,
    SizeMismatch {
        received: u64,
        expected: u64,
    },
    PersistedSizeMismatch {
        expected: u64,
        actual: u64,
    },
    CollisionLimit,
    Closed,
    Io {
        code: &'static str,
        detail: &'static str,
    },
}

impl TransferError {
    pub(crate) fn from_io(err: &io::Error, detail: &'static str) -> Self {
        Self::Io {
            code: os_error_code(err),
            detail,
        }
    }

    pub(crate) fn into_napi(self) -> Error {
        // Error strings are surfaced across N-API and may reach logs or remote peers.
        // Never include raw filesystem paths or payload bytes here.
        match self {
            Self::InvalidArg(msg) => Error::new(Status::InvalidArg, msg),
            Self::OutsideProject => {
                Error::from_reason("TRANSFER_OUTSIDE_PROJECT: File path escapes project root")
            }
            Self::RealpathMismatch => Error::from_reason(
                "TRANSFER_REALPATH_MISMATCH: File path changed after authorization",
            ),
            Self::NotFound => Error::from_reason("TRANSFER_NOT_FOUND: File not found"),
            Self::Forbidden => Error::from_reason("TRANSFER_FORBIDDEN: Permission denied"),
            Self::IsDirectory => {
                Error::from_reason("TRANSFER_IS_DIRECTORY: Target path is a directory")
            }
            Self::NotFile => {
                Error::from_reason("TRANSFER_NOT_FILE: Target path is not a regular file")
            }
            Self::OffsetExceedsSize => {
                Error::from_reason("TRANSFER_OFFSET_EXCEEDS_SIZE: offset exceeds file size")
            }
            Self::EndedEarly { sent, expected } => Error::from_reason(format!(
                "TRANSFER_ENDED_EARLY: File ended early while reading (sent {sent} of {expected} bytes)"
            )),
            Self::SizeOverflow => {
                Error::from_reason("TRANSFER_SIZE_OVERFLOW: Received more bytes than declared size")
            }
            Self::SizeMismatch { received, expected } => Error::from_reason(format!(
                "TRANSFER_SIZE_MISMATCH: Incomplete transfer: received {received} of {expected} bytes"
            )),
            Self::PersistedSizeMismatch { expected, actual } => Error::from_reason(format!(
                "TRANSFER_PERSISTED_SIZE_MISMATCH: Persisted file size mismatch: expected {expected} bytes on disk, found {actual}"
            )),
            Self::CollisionLimit => Error::from_reason(
                "TRANSFER_COLLISION_LIMIT: Too many filename collisions in target directory",
            ),
            Self::Closed => Error::from_reason("TRANSFER_CLOSED: Transfer handle is closed"),
            Self::Io { code, detail } => {
                Error::from_reason(format!("TRANSFER_IO:{code}: {detail}"))
            }
        }
    }
}

pub(crate) type TransferResult<T> = std::result::Result<T, TransferError>;

pub(crate) fn parse_safe_u64(value: f64, msg: &'static str) -> TransferResult<u64> {
    if !value.is_finite() || value < 0.0 || value > MAX_SAFE_JS_INT_F64 || value.fract() != 0.0 {
        return Err(TransferError::InvalidArg(msg));
    }
    Ok(value as u64)
}

pub(crate) fn canonicalize_strip(path: &Path) -> io::Result<String> {
    let real = fs::canonicalize(path)?;
    let raw = real.to_string_lossy().into_owned();
    if cfg!(windows) {
        Ok(strip_windows_prefix(&raw))
    } else {
        Ok(raw)
    }
}

// Keep the file alive for as long as a queued operation owns it. In particular,
// a JS finalizer must not cancel a commit whose promise is still in flight.
struct FileWorker<T: Send + 'static> {
    slot: Arc<tokio::sync::Mutex<Option<T>>>,
    cancelled: Arc<AtomicBool>,
    runtime: tokio::runtime::Handle,
}

impl<T: Send + 'static> FileWorker<T> {
    fn new(state: T) -> Self {
        Self {
            slot: Arc::new(tokio::sync::Mutex::new(Some(state))),
            cancelled: Default::default(),
            runtime: tokio::runtime::Handle::current(),
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    async fn run<U: Send + 'static>(
        &self,
        finish: bool,
        operation: impl FnOnce(&mut T, &AtomicBool) -> TransferResult<U> + Send + 'static,
    ) -> napi::Result<U> {
        if self.is_cancelled() {
            return Err(TransferError::Closed.into_napi());
        }
        let mut slot = self.slot.clone().lock_owned().await;
        let cancelled = self.cancelled.clone();
        tokio::task::spawn_blocking(move || {
            if cancelled.load(Ordering::Acquire) {
                return Err(TransferError::Closed);
            }
            let state = slot.as_mut().ok_or(TransferError::Closed)?;
            let result = operation(state, &cancelled)?;
            if finish {
                slot.take();
            } else if cancelled.load(Ordering::Acquire) {
                return Err(TransferError::Closed);
            }
            Ok(result)
        })
        .await
        .map_err(|_| Error::from_reason("TRANSFER_IO:EIO: File transfer task failed"))?
        .map_err(TransferError::into_napi)
    }

    async fn close(
        &self,
        cleanup: impl FnOnce(&mut T) -> TransferResult<()> + Send + 'static,
    ) -> napi::Result<()> {
        self.cancel();
        let mut slot = self.slot.clone().lock_owned().await;
        if slot.is_none() {
            return Ok(());
        }
        tokio::task::spawn_blocking(move || {
            if let Some(mut state) = slot.take() {
                cleanup(&mut state)?;
            }
            Ok(())
        })
        .await
        .map_err(|_| Error::from_reason("TRANSFER_IO:EIO: File transfer close failed"))?
        .map_err(TransferError::into_napi)
    }
}

impl<T: Send + 'static> Drop for FileWorker<T> {
    fn drop(&mut self) {
        // Explicit close normally drained the slot. If this handle was
        // abandoned, perform any final I/O off the Node event loop as well.
        if let Ok(mut slot) = self.slot.try_lock()
            && let Some(state) = slot.take()
        {
            self.runtime.spawn_blocking(move || drop(state));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::assembler::ByteAssembler;
    use super::download::{DownloadOpenParams, DownloadState};
    use super::upload::{
        PartWriterParams, WriterState, clear_uploads_sync, format_collision_filename,
        open_part_writer_sync, open_upload_temp_sync,
    };
    use super::*;
    use sha2::{Digest, Sha256};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    fn make_temp_dir(label: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kettu-transfer-test-{label}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        let mut out = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{b:02x}");
        }
        out
    }

    #[test]
    fn download_reads_ranges_hashes_and_detects_truncation() {
        let dir = make_temp_dir("download");
        let file = dir.join("sample.bin");
        let payload: Vec<u8> = (0..(150 * 1024))
            .map(|i| ((i * 29 + 7) & 0xff) as u8)
            .collect();
        fs::write(&file, &payload).expect("write payload");

        let cancelled = AtomicBool::new(false);
        let mut state = DownloadState::open(
            file.to_string_lossy().as_ref(),
            DownloadOpenParams {
                offset: 100,
                length: Some(70_000),
                verify_exact_realpath: false,
                project_path: None,
                raw_path: None,
            },
        )
        .expect("open download");

        assert_eq!(state.size, payload.len() as u64);
        assert_eq!(state.offset, 100);
        assert_eq!(state.length, 70_000);

        let expected_slice = &payload[100..70_100];
        assert_eq!(
            state.hash_sha256(&cancelled).expect("hash range"),
            sha256_hex(expected_slice)
        );

        let first = state
            .read_next(32_768, &cancelled)
            .expect("read chunk 1")
            .unwrap();
        let second = state
            .read_next(32_768, &cancelled)
            .expect("read chunk 2")
            .unwrap();
        let third = state
            .read_next(32_768, &cancelled)
            .expect("read chunk 3")
            .unwrap();
        let eof = state.read_next(32_768, &cancelled).expect("read eof");
        assert!(eof.is_none());

        let mut reassembled = Vec::new();
        reassembled.extend_from_slice(&first);
        reassembled.extend_from_slice(&second);
        reassembled.extend_from_slice(&third);
        assert_eq!(reassembled, expected_slice);

        // Positional read_at clamps to authorized range.
        let tail = state.read_at(69_990, 64, &cancelled).expect("read tail");
        assert_eq!(tail, &expected_slice[69_990..]);

        // Truncate the underlying file mid-download and verify EndedEarly is reported.
        let mut trunc_state = DownloadState::open(
            file.to_string_lossy().as_ref(),
            DownloadOpenParams {
                offset: 0,
                length: None,
                verify_exact_realpath: false,
                project_path: None,
                raw_path: None,
            },
        )
        .expect("open for truncation");
        let _ = trunc_state
            .read_next(64 * 1024, &cancelled)
            .expect("first chunk");
        fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .expect("open for set_len")
            .set_len(70 * 1024)
            .expect("truncate");
        let err = trunc_state
            .read_next(64 * 1024, &cancelled)
            .expect_err("truncated read must fail");
        assert!(matches!(err, TransferError::EndedEarly { .. }));

        // Directory and out-of-range offset errors.
        let dir_err = DownloadState::open(
            dir.to_string_lossy().as_ref(),
            DownloadOpenParams::default(),
        )
        .expect_err("directory must fail");
        assert_eq!(dir_err, TransferError::IsDirectory);

        let offset_err = DownloadState::open(
            file.to_string_lossy().as_ref(),
            DownloadOpenParams {
                offset: 999_999,
                ..Default::default()
            },
        )
        .expect_err("offset past size must fail");
        assert_eq!(offset_err, TransferError::OffsetExceedsSize);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_enforces_project_symlink_containment_and_exact_realpath() {
        let dir = make_temp_dir("symlink");
        let project = dir.join("project");
        let outside = dir.join("outside");
        fs::create_dir_all(&project).expect("mkdir project");
        fs::create_dir_all(&outside).expect("mkdir outside");

        let inside_file = project.join("inside.txt");
        let secret_file = outside.join("secret.txt");
        fs::write(&inside_file, b"inside").expect("write inside");
        fs::write(&secret_file, b"secret").expect("write secret");

        let escape_link = project.join("escape.txt");
        let safe_link = project.join("safe.txt");

        #[cfg(unix)]
        let linked = {
            use std::os::unix::fs::symlink;
            symlink(&secret_file, &escape_link).is_ok() && symlink(&inside_file, &safe_link).is_ok()
        };
        #[cfg(windows)]
        let linked = {
            use std::os::windows::fs::symlink_file;
            symlink_file(&secret_file, &escape_link).is_ok()
                && symlink_file(&inside_file, &safe_link).is_ok()
        };
        #[cfg(not(any(unix, windows)))]
        let linked = false;

        if linked {
            let escaped = DownloadState::open(
                escape_link.to_string_lossy().as_ref(),
                DownloadOpenParams {
                    project_path: Some(project.to_string_lossy().into_owned()),
                    raw_path: Some("escape.txt".to_string()),
                    ..Default::default()
                },
            )
            .expect_err("escaping symlink must be rejected");
            assert_eq!(escaped, TransferError::OutsideProject);

            // Leading-space relative paths like " /secret.txt" must stay project-scoped
            // instead of being trimmed into an absolute path (#7228).
            assert!(download::is_raw_path_relative(" /secret.txt", false));
            assert!(download::is_raw_path_relative(" /secret.txt", true));
            assert!(download::is_raw_path_relative(" ~/secret.txt", false));
            assert!(download::is_raw_path_relative(" C:\\secret.txt", true));
            assert!(download::is_raw_path_relative(" note.txt", false));
            assert!(!download::is_raw_path_relative("/secret.txt", false));
            assert!(!download::is_raw_path_relative("~/secret.txt", false));
            assert!(!download::is_raw_path_relative("C:\\secret.txt", true));

            let space_dir = project.join(" ");
            #[cfg(unix)]
            let space_linked = {
                use std::os::unix::fs::symlink;
                symlink(&outside, &space_dir).is_ok()
            };
            #[cfg(windows)]
            let space_linked = {
                use std::os::windows::fs::symlink_dir;
                symlink_dir(&outside, &space_dir).is_ok()
            };
            #[cfg(not(any(unix, windows)))]
            let space_linked = false;
            if space_linked {
                let space_escape = DownloadState::open(
                    space_dir.join("secret.txt").to_string_lossy().as_ref(),
                    DownloadOpenParams {
                        project_path: Some(project.to_string_lossy().into_owned()),
                        raw_path: Some(" /secret.txt".to_string()),
                        ..Default::default()
                    },
                )
                .expect_err("leading-space symlink escape must be rejected");
                assert_eq!(space_escape, TransferError::OutsideProject);
            }

            let ok = DownloadState::open(
                safe_link.to_string_lossy().as_ref(),
                DownloadOpenParams {
                    project_path: Some(project.to_string_lossy().into_owned()),
                    raw_path: Some("safe.txt".to_string()),
                    ..Default::default()
                },
            )
            .expect("safe symlink inside project should open");
            assert_eq!(ok.size, 6);

            let mismatch = DownloadState::open(
                safe_link.to_string_lossy().as_ref(),
                DownloadOpenParams {
                    verify_exact_realpath: true,
                    ..Default::default()
                },
            )
            .expect_err("symlink must fail exact realpath check");
            assert_eq!(mismatch, TransferError::RealpathMismatch);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn upload_temp_writes_reads_cleans_and_enforces_size_bounds() {
        let dir = make_temp_dir("upload-temp");
        let uploads_dir = dir.join("uploads");
        fs::create_dir_all(&uploads_dir).expect("mkdir uploads");
        fs::write(uploads_dir.join("stale.part"), b"stale").expect("write stale");

        clear_uploads_sync(uploads_dir.to_string_lossy().as_ref()).expect("clear uploads");
        assert!(uploads_dir.is_dir());
        assert_eq!(fs::read_dir(&uploads_dir).unwrap().count(), 0);

        let mut writer =
            open_upload_temp_sync(uploads_dir.to_string_lossy().as_ref(), 10).expect("open temp");
        let part_path = writer.part_path.clone();
        assert!(part_path.exists());

        assert_eq!(writer.write_chunk(b"hello ").expect("chunk 1"), 6);
        assert_eq!(
            writer
                .write_chunk(b"world!")
                .expect_err("overflow must fail"),
            TransferError::SizeOverflow
        );
        assert_eq!(
            writer.finish(false).expect_err("short finish must fail"),
            TransferError::SizeMismatch {
                received: 6,
                expected: 10
            }
        );
        assert_eq!(writer.write_chunk(b"rust").expect("chunk 2"), 10);
        let done = writer.finish(false).expect("finish");
        assert_eq!(done.bytes_written, 10.0);

        let bytes = writer.read_and_cleanup().expect("read and cleanup");
        assert_eq!(bytes, b"hello rust");
        assert!(!part_path.exists());

        // Aborting removes the partial file immediately.
        let mut aborted =
            open_upload_temp_sync(uploads_dir.to_string_lossy().as_ref(), 5).expect("open abort");
        let abort_path = aborted.part_path.clone();
        aborted.write_chunk(b"ab").expect("write");
        aborted.abort().unwrap();
        assert!(!abort_path.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn replaced_staging_entry_is_never_read_published_or_removed() {
        let dir = make_temp_dir("part-replaced");
        let mut writer = open_upload_temp_sync(dir.to_str().unwrap(), 4).unwrap();
        writer.write_chunk(b"ours").unwrap();
        writer.finish(true).unwrap();
        let staged = writer.part_path.clone();
        let saved = dir.join("saved");
        fs::rename(&staged, &saved).unwrap();
        fs::write(&staged, b"swap").unwrap();
        let dest = dir.join("result");
        fs::write(&dest, b"old").unwrap();
        assert_eq!(
            writer.read_and_cleanup().unwrap_err(),
            TransferError::RealpathMismatch
        );
        assert_eq!(
            writer.commit_to_path(&dest).unwrap_err(),
            TransferError::RealpathMismatch
        );
        assert_eq!(writer.abort().unwrap_err(), TransferError::RealpathMismatch);
        drop(writer);
        assert_eq!(fs::read(&staged).unwrap(), b"swap");
        assert_eq!(fs::read(&dest).unwrap(), b"old");
        assert_eq!(fs::read(&saved).unwrap(), b"ours");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn part_writer_hashes_syncs_and_handles_collisions() {
        let dir = make_temp_dir("part-writer");
        let part1 = dir.join(".upload-1.part");
        let mut writer = open_part_writer_sync(PartWriterParams {
            part_path: part1.clone(),
            declared_size: Some(11),
            compute_sha256: true,
            mode: 0o600,
            create_parent_dir: true,
        })
        .expect("open part");
        writer.write_chunk(b"hello ").expect("w1");
        writer.write_chunk(b"world").expect("w2");
        let finished = writer.finish(true).expect("finish sync");
        assert_eq!(finished.bytes_written, 11.0);
        assert_eq!(
            finished.sha256.as_deref(),
            Some(sha256_hex(b"hello world").as_str())
        );

        let commit1 = writer
            .commit_to_dir(&dir, "report.pdf", false)
            .expect("commit 1");
        assert_eq!(commit1.saved_name, "report.pdf");
        assert_eq!(fs::read(&commit1.saved_path).unwrap(), b"hello world");
        assert!(!part1.exists());

        // Second upload with same name renames cleanly to "report (1).pdf".
        let part2 = dir.join(".upload-2.part");
        let mut writer2: WriterState = open_part_writer_sync(PartWriterParams {
            part_path: part2,
            declared_size: Some(4),
            compute_sha256: false,
            mode: 0o600,
            create_parent_dir: false,
        })
        .expect("open part 2");
        writer2.write_chunk(b"next").expect("w");
        writer2.finish(true).expect("finish 2");
        let commit2 = writer2
            .commit_to_dir(&dir, "report.pdf", false)
            .expect("commit 2");
        assert_eq!(commit2.saved_name, "report (1).pdf");
        assert_eq!(fs::read(&commit2.saved_path).unwrap(), b"next");
        assert_eq!(fs::read(&commit1.saved_path).unwrap(), b"hello world");

        assert_eq!(format_collision_filename("a.txt", 0), "a.txt");
        assert_eq!(format_collision_filename("a.txt", 1), "a (1).txt");
        assert_eq!(format_collision_filename("README", 2), "README (2)");
        let long_name = format!("{}.bin", "x".repeat(250));
        let collided = format_collision_filename(&long_name, 12);
        assert!(collided.len() <= 255);
        assert!(collided.ends_with(" (12).bin"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn byte_assembler_reassembles_and_enforces_exact_bounds() {
        let mut asm = ByteAssembler::new(10, MAX_ASSEMBLER_BYTES).expect("new assembler");
        assert_eq!(asm.push(b"abc").expect("p1"), 3);
        assert_eq!(asm.push(b"defghij").expect("p2"), 10);
        assert_eq!(
            asm.push(b"k").expect_err("overflow must fail"),
            TransferError::SizeOverflow
        );
        assert_eq!(asm.received(), 10);
        let out = asm.finish().expect("finish");
        assert_eq!(out, b"abcdefghij");
        assert_eq!(
            asm.finish().expect_err("second finish must fail"),
            TransferError::Closed
        );

        let mut short = ByteAssembler::new(5, MAX_ASSEMBLER_BYTES).expect("short");
        short.push(b"ab").expect("p");
        assert_eq!(
            short.finish().expect_err("short finish must fail"),
            TransferError::SizeMismatch {
                received: 2,
                expected: 5
            }
        );

        let mut empty = ByteAssembler::new(0, 1024).expect("empty");
        assert_eq!(empty.finish().expect("finish empty"), Vec::<u8>::new());

        assert_eq!(
            ByteAssembler::new(1025, 1024).expect_err("over max must fail"),
            TransferError::SizeOverflow
        );
    }
}
