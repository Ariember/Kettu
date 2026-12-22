//! Atomic export file writes, bounded-memory copies, and async chunked streams.
//!
//! All filesystem staging, mode preservation, `sync_all`, explicit close error
//! handling, Windows transient rename retries, and rollback cleanup execute on
//! libuv worker threads via N-API `AsyncTask` so the Node.js event loop never
//! blocks and file contents or secrets never leak into error messages.

mod ops;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use napi::bindgen_prelude::{AsyncTask, Buffer, Env, Error, JsValue, Result, Task};
use napi_derive::napi;

use ops::{
    ActiveExportStream, ExportResult, ExportWriteError, RealExportFs, copy_export_with,
    write_export_with,
};

fn to_napi_error(env: &Env, error: ExportWriteError) -> Error {
    let reason = error.format_message();
    let Ok(mut object) = env.create_error(Error::from_reason(reason.clone())) else {
        return Error::from_reason(reason);
    };
    if error.code == "ABORT_ERR"
        && let Err(err) = object.set("name", "AbortError")
    {
        return err;
    }
    if let Err(err) = object.set("code", error.code) {
        return err;
    }
    if let Err(err) = object.set("syscall", error.syscall) {
        return err;
    }
    Error::from(object.to_unknown())
}

fn write_export_file_sync(
    target_path: &str,
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> ExportResult<()> {
    write_export_with(RealExportFs, Path::new(target_path), bytes, cancel)
}

fn copy_export_file_sync(
    source_path: &str,
    target_path: &str,
    cancel: Option<&AtomicBool>,
) -> ExportResult<()> {
    copy_export_with(
        RealExportFs,
        Path::new(source_path),
        Path::new(target_path),
        cancel,
    )
}

struct StreamShared {
    state: Mutex<Option<ActiveExportStream<RealExportFs>>>,
    cancelled: Arc<AtomicBool>,
    bytes_written: AtomicU64,
}

impl StreamShared {
    fn new(stream: ActiveExportStream<RealExportFs>, cancelled: Arc<AtomicBool>) -> Self {
        Self {
            state: Mutex::new(Some(stream)),
            cancelled,
            bytes_written: AtomicU64::new(0),
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    fn write_chunk(&self, bytes: &[u8]) -> ExportResult<()> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(stream) = guard.as_mut() else {
            return Err(if self.cancelled.load(Ordering::Acquire) {
                ExportWriteError::cancelled()
            } else {
                ExportWriteError::closed("write")
            });
        };
        match stream.write_chunk(bytes, Some(&self.cancelled)) {
            Ok(written) => {
                self.bytes_written.fetch_add(written, Ordering::Release);
                Ok(())
            }
            Err(err) => {
                *guard = None;
                Err(err)
            }
        }
    }

    fn commit(&self) -> ExportResult<()> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(mut stream) = guard.take() else {
            return Err(if self.cancelled.load(Ordering::Acquire) {
                ExportWriteError::cancelled()
            } else {
                ExportWriteError::closed("close")
            });
        };
        stream.commit(Some(&self.cancelled))
    }

    fn abort(&self) {
        self.cancel();
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mut stream) = guard.take() {
            stream.abort();
        }
    }
}

#[napi]
pub struct NativeExportStream {
    inner: Arc<StreamShared>,
}

impl NativeExportStream {
    fn new(stream: ActiveExportStream<RealExportFs>, cancelled: Arc<AtomicBool>) -> Self {
        Self {
            inner: Arc::new(StreamShared::new(stream, cancelled)),
        }
    }
}

impl Drop for StreamShared {
    fn drop(&mut self) {
        // A pending write or commit owns an Arc. Only the final owner can
        // abandon the staging file, and cleanup may block on a network drive.
        if let Some(stream) = self
            .state
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = std::thread::Builder::new()
                .name("export-cleanup".into())
                .spawn(move || drop(stream));
        }
    }
}

#[napi]
impl NativeExportStream {
    #[napi]
    pub fn write_chunk(&self, chunk: Buffer) -> AsyncTask<WriteExportChunkTask> {
        AsyncTask::new(WriteExportChunkTask {
            inner: Arc::clone(&self.inner),
            chunk: Some(chunk),
        })
    }

    #[napi]
    pub fn commit(&self) -> AsyncTask<CommitExportStreamTask> {
        AsyncTask::new(CommitExportStreamTask {
            inner: Arc::clone(&self.inner),
        })
    }

    #[napi]
    pub fn abort(&self) -> AsyncTask<AbortExportStreamTask> {
        self.inner.cancel();
        AsyncTask::new(AbortExportStreamTask {
            inner: Arc::clone(&self.inner),
        })
    }

    #[napi]
    pub fn cancel(&self) {
        self.inner.cancel();
    }

    #[napi(getter)]
    pub fn bytes_written(&self) -> f64 {
        self.inner.bytes_written.load(Ordering::Acquire) as f64
    }
}

#[napi]
pub struct ExportWriteCancel {
    cancelled: Arc<AtomicBool>,
}

#[napi]
impl ExportWriteCancel {
    #[napi]
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    #[napi]
    pub fn write_file(&self, target_path: String, data: Buffer) -> AsyncTask<WriteExportFileTask> {
        AsyncTask::new(WriteExportFileTask {
            target_path,
            data: Some(data),
            cancel: Some(Arc::clone(&self.cancelled)),
        })
    }

    #[napi]
    pub fn copy_file(
        &self,
        source_path: String,
        target_path: String,
    ) -> AsyncTask<CopyExportFileTask> {
        AsyncTask::new(CopyExportFileTask {
            source_path,
            target_path,
            cancel: Some(Arc::clone(&self.cancelled)),
        })
    }

    #[napi]
    pub fn open_stream(&self, target_path: String) -> AsyncTask<OpenExportStreamTask> {
        AsyncTask::new(OpenExportStreamTask {
            target_path,
            cancel: Arc::clone(&self.cancelled),
        })
    }
}

#[napi]
pub fn create_export_write_cancel() -> ExportWriteCancel {
    ExportWriteCancel {
        cancelled: Arc::new(AtomicBool::new(false)),
    }
}

pub struct WriteExportFileTask {
    target_path: String,
    data: Option<Buffer>,
    cancel: Option<Arc<AtomicBool>>,
}

#[napi]
pub fn write_export_file_atomic(
    target_path: String,
    data: Buffer,
) -> AsyncTask<WriteExportFileTask> {
    AsyncTask::new(WriteExportFileTask {
        target_path,
        data: Some(data),
        cancel: None,
    })
}

impl Task for WriteExportFileTask {
    type Output = ExportResult<()>;
    type JsValue = ();

    fn compute(&mut self) -> Result<Self::Output> {
        let bytes = self.data.as_deref().unwrap_or(&[]);
        Ok(write_export_file_sync(
            &self.target_path,
            bytes,
            self.cancel.as_deref(),
        ))
    }

    fn resolve(&mut self, env: Env, output: Self::Output) -> Result<Self::JsValue> {
        // Release the JS Buffer reference back on the JS thread.
        self.data = None;
        output.map_err(|err| to_napi_error(&env, err))
    }

    fn reject(&mut self, _env: Env, err: Error) -> Result<Self::JsValue> {
        self.data = None;
        Err(err)
    }
}

pub struct CopyExportFileTask {
    source_path: String,
    target_path: String,
    cancel: Option<Arc<AtomicBool>>,
}

#[napi]
pub fn copy_export_file_atomic(
    source_path: String,
    target_path: String,
) -> AsyncTask<CopyExportFileTask> {
    AsyncTask::new(CopyExportFileTask {
        source_path,
        target_path,
        cancel: None,
    })
}

impl Task for CopyExportFileTask {
    type Output = ExportResult<()>;
    type JsValue = ();

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(copy_export_file_sync(
            &self.source_path,
            &self.target_path,
            self.cancel.as_deref(),
        ))
    }

    fn resolve(&mut self, env: Env, output: Self::Output) -> Result<Self::JsValue> {
        output.map_err(|err| to_napi_error(&env, err))
    }
}

pub struct OpenExportStreamTask {
    target_path: String,
    cancel: Arc<AtomicBool>,
}

#[napi]
pub fn open_export_stream(target_path: String) -> AsyncTask<OpenExportStreamTask> {
    AsyncTask::new(OpenExportStreamTask {
        target_path,
        cancel: Arc::new(AtomicBool::new(false)),
    })
}

impl Task for OpenExportStreamTask {
    type Output = ExportResult<NativeExportStream>;
    type JsValue = NativeExportStream;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(ActiveExportStream::open(
            RealExportFs,
            Path::new(&self.target_path),
            Some(&self.cancel),
        )
        .map(|stream| NativeExportStream::new(stream, Arc::clone(&self.cancel))))
    }

    fn resolve(&mut self, env: Env, output: Self::Output) -> Result<Self::JsValue> {
        output.map_err(|err| to_napi_error(&env, err))
    }
}

pub struct WriteExportChunkTask {
    inner: Arc<StreamShared>,
    chunk: Option<Buffer>,
}

impl Task for WriteExportChunkTask {
    type Output = ExportResult<()>;
    type JsValue = ();

    fn compute(&mut self) -> Result<Self::Output> {
        let bytes = self.chunk.as_deref().unwrap_or(&[]);
        Ok(self.inner.write_chunk(bytes))
    }

    fn resolve(&mut self, env: Env, output: Self::Output) -> Result<Self::JsValue> {
        self.chunk = None;
        output.map_err(|err| to_napi_error(&env, err))
    }

    fn reject(&mut self, _env: Env, err: Error) -> Result<Self::JsValue> {
        self.chunk = None;
        Err(err)
    }
}

pub struct CommitExportStreamTask {
    inner: Arc<StreamShared>,
}

impl Task for CommitExportStreamTask {
    type Output = ExportResult<()>;
    type JsValue = ();

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(self.inner.commit())
    }

    fn resolve(&mut self, env: Env, output: Self::Output) -> Result<Self::JsValue> {
        output.map_err(|err| to_napi_error(&env, err))
    }
}

pub struct AbortExportStreamTask {
    inner: Arc<StreamShared>,
}

impl Task for AbortExportStreamTask {
    type Output = ();
    type JsValue = ();

    fn compute(&mut self) -> Result<Self::Output> {
        self.inner.abort();
        Ok(())
    }

    fn resolve(&mut self, _env: Env, (): ()) -> Result<Self::JsValue> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::ops::{COPY_BUFFER_BYTES, EntryInfo, EntryKind, ExportFs, WRITE_CHUNK_BYTES};
    use super::*;
    use std::collections::VecDeque;
    use std::fs::{self, File};
    use std::path::PathBuf;
    use std::thread;
    use std::time::Duration;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let raw = std::env::temp_dir().join(format!(
                "kettu-export-write-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&raw).unwrap();
            let path = fs::canonicalize(&raw).unwrap_or(raw);
            Self { path }
        }

        fn join(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }

        fn entries(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.path)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    type WriteHook = Box<dyn FnMut(&mut File, &[u8], Option<u64>) -> ExportResult<usize>>;
    type ReadHook = Box<dyn FnMut(&mut File, &mut [u8]) -> ExportResult<usize>>;
    type ChmodHook = Box<dyn FnMut(&mut File, u32) -> ExportResult<()>>;
    type SyncHook = Box<dyn FnMut(&mut File) -> ExportResult<()>>;
    type CloseHook = Box<dyn FnMut(File) -> ExportResult<()>>;
    type RenameHook = Box<dyn FnMut(&Path, &Path) -> ExportResult<()>>;
    type LstatHook = Box<dyn FnMut(&Path) -> ExportResult<EntryInfo>>;

    struct FaultFs {
        inner: RealExportFs,
        is_windows_override: Option<bool>,
        opened_temps: Vec<PathBuf>,
        sleeps: Vec<Duration>,
        tokens: VecDeque<String>,
        write_hook: Option<WriteHook>,
        read_hook: Option<ReadHook>,
        chmod_hook: Option<ChmodHook>,
        sync_hook: Option<SyncHook>,
        close_write_hook: Option<CloseHook>,
        rename_hook: Option<RenameHook>,
        lstat_hook: Option<LstatHook>,
        unlinked: Vec<PathBuf>,
    }

    impl FaultFs {
        fn new() -> Self {
            Self {
                inner: RealExportFs,
                is_windows_override: None,
                opened_temps: Vec::new(),
                sleeps: Vec::new(),
                tokens: VecDeque::new(),
                write_hook: None,
                read_hook: None,
                chmod_hook: None,
                sync_hook: None,
                close_write_hook: None,
                rename_hook: None,
                lstat_hook: None,
                unlinked: Vec::new(),
            }
        }
    }

    impl ExportFs for FaultFs {
        type WriteHandle = File;
        type ReadHandle = File;

        fn is_windows(&self) -> bool {
            self.is_windows_override
                .unwrap_or_else(|| self.inner.is_windows())
        }

        fn lstat(&mut self, path: &Path) -> ExportResult<EntryInfo> {
            if let Some(hook) = self.lstat_hook.as_mut() {
                hook(path)
            } else {
                self.inner.lstat(path)
            }
        }

        fn stat(&mut self, path: &Path) -> ExportResult<EntryInfo> {
            self.inner.stat(path)
        }

        fn realpath(&mut self, path: &Path) -> ExportResult<PathBuf> {
            self.inner.realpath(path)
        }

        fn open_exclusive(&mut self, path: &Path, mode: u32) -> ExportResult<File> {
            let file = self.inner.open_exclusive(path, mode)?;
            self.opened_temps.push(path.to_path_buf());
            Ok(file)
        }

        fn open_special_write(&mut self, path: &Path) -> ExportResult<File> {
            self.inner.open_special_write(path)
        }

        fn write_once(
            &mut self,
            handle: &mut File,
            bytes: &[u8],
            offset: Option<u64>,
        ) -> ExportResult<usize> {
            if let Some(hook) = self.write_hook.as_mut() {
                hook(handle, bytes, offset)
            } else {
                self.inner.write_once(handle, bytes, offset)
            }
        }

        fn fchmod(&mut self, handle: &mut File, mode: u32) -> ExportResult<()> {
            if let Some(hook) = self.chmod_hook.as_mut() {
                hook(handle, mode)
            } else {
                self.inner.fchmod(handle, mode)
            }
        }

        fn sync(&mut self, handle: &mut File) -> ExportResult<()> {
            if let Some(hook) = self.sync_hook.as_mut() {
                hook(handle)
            } else {
                self.inner.sync(handle)
            }
        }

        fn close_write(&mut self, handle: File) -> ExportResult<()> {
            if let Some(hook) = self.close_write_hook.as_mut() {
                hook(handle)
            } else {
                self.inner.close_write(handle)
            }
        }

        fn open_read(&mut self, path: &Path) -> ExportResult<File> {
            self.inner.open_read(path)
        }

        fn read_once(&mut self, handle: &mut File, buf: &mut [u8]) -> ExportResult<usize> {
            if let Some(hook) = self.read_hook.as_mut() {
                hook(handle, buf)
            } else {
                self.inner.read_once(handle, buf)
            }
        }

        fn close_read(&mut self, handle: File) -> ExportResult<()> {
            self.inner.close_read(handle)
        }

        fn rename(&mut self, from: &Path, to: &Path) -> ExportResult<()> {
            if let Some(hook) = self.rename_hook.as_mut() {
                hook(from, to)
            } else {
                self.inner.rename(from, to)
            }
        }

        fn unlink(&mut self, path: &Path) -> ExportResult<()> {
            self.unlinked.push(path.to_path_buf());
            self.inner.unlink(path)
        }

        fn random_hex(&mut self) -> String {
            self.tokens
                .pop_front()
                .unwrap_or_else(|| self.inner.random_hex())
        }

        fn sleep(&mut self, duration: Duration) {
            self.sleeps.push(duration);
        }
    }

    #[test]
    fn writes_new_empty_and_overwrites_without_touching_user_tmp() {
        let dir = TempDir::new("basic");
        let md = dir.join("notes.md");
        write_export_with(RealExportFs, &md, b"# Title\n\nBody\n", None).unwrap();
        assert_eq!(fs::read_to_string(&md).unwrap(), "# Title\n\nBody\n");

        let empty = dir.join("empty.md");
        write_export_with(RealExportFs, &empty, b"", None).unwrap();
        assert_eq!(fs::read(&empty).unwrap(), b"");

        let user_tmp = dir.join("notes.md.tmp");
        fs::write(&user_tmp, "user-owned-tmp").unwrap();
        write_export_with(RealExportFs, &md, b"replacement", None).unwrap();
        assert_eq!(fs::read_to_string(&md).unwrap(), "replacement");
        assert_eq!(fs::read_to_string(&user_tmp).unwrap(), "user-owned-tmp");
        assert_eq!(dir.entries(), vec!["empty.md", "notes.md", "notes.md.tmp"]);
    }

    #[test]
    fn preserves_target_and_cleans_temp_on_mid_write_efbig() {
        let dir = TempDir::new("efbig");
        let target = dir.join("notes.md");
        fs::write(&target, "original").unwrap();
        #[cfg(unix)]
        let before_ino = {
            use std::os::unix::fs::MetadataExt;
            fs::metadata(&target).unwrap().ino()
        };

        let mut fault = FaultFs::new();
        fault.write_hook = Some(Box::new(|file, bytes, offset| {
            let start = offset.unwrap_or(0);
            if start >= 4096 {
                return Err(ExportWriteError::code("EFBIG", "write"));
            }
            let allow = (4096 - start) as usize;
            RealExportFs.write_once(file, &bytes[..bytes.len().min(allow)], offset)
        }));

        let mut stream = ActiveExportStream::open(fault, &target, None).unwrap();
        let err = stream.write_chunk(&vec![b'a'; 8192], None).unwrap_err();
        assert_eq!(err.code, "EFBIG");
        assert_eq!(err.syscall, "write");
        assert_eq!(stream.fs_mut().opened_temps.len(), 1);
        assert_ne!(stream.fs_mut().opened_temps[0], target);
        assert_eq!(
            stream.fs_mut().opened_temps[0].parent(),
            Some(dir.path.as_path())
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(fs::metadata(&target).unwrap().ino(), before_ino);
        }
        assert_eq!(dir.entries(), vec!["notes.md"]);
    }

    #[test]
    fn preserves_target_and_cleans_temp_on_enospc_sync_eio_and_close_failure() {
        let dir = TempDir::new("io-faults");
        let target = dir.join("notes.md");
        fs::write(&target, "original").unwrap();

        let mut fault = FaultFs::new();
        fault.write_hook = Some(Box::new(|_, _, _| {
            Err(ExportWriteError::code("ENOSPC", "write"))
        }));
        let err = write_export_with(fault, &target, b"new-body", None).unwrap_err();
        assert_eq!(err.code, "ENOSPC");
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
        assert_eq!(dir.entries(), vec!["notes.md"]);

        let mut fault = FaultFs::new();
        fault.sync_hook = Some(Box::new(|_| Err(ExportWriteError::code("EIO", "fsync"))));
        let err = write_export_with(fault, &target, b"new-body", None).unwrap_err();
        assert_eq!(err.code, "EIO");
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
        assert_eq!(dir.entries(), vec!["notes.md"]);

        let close_calls = Arc::new(AtomicU64::new(0));
        let close_calls_ref = Arc::clone(&close_calls);
        let mut fault = FaultFs::new();
        fault.close_write_hook = Some(Box::new(move |file| {
            close_calls_ref.fetch_add(1, Ordering::Relaxed);
            RealExportFs.close_write(file)?;
            Err(ExportWriteError::code("ENOSPC", "close"))
        }));
        let err = write_export_with(fault, &target, b"new-body", None).unwrap_err();
        assert_eq!(err.code, "ENOSPC");
        assert_eq!(close_calls.load(Ordering::Relaxed), 1);
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
        assert_eq!(dir.entries(), vec!["notes.md"]);
    }

    #[test]
    fn handles_chunked_short_writes_and_rejects_zero_or_invalid_progress() {
        let dir = TempDir::new("short-write");
        let target = dir.join("short.md");
        fs::write(&target, "original").unwrap();

        let chunks = Arc::new(Mutex::new(Vec::<usize>::new()));
        let chunks_ref = Arc::clone(&chunks);
        let mut fault = FaultFs::new();
        fault.write_hook = Some(Box::new(move |file, bytes, offset| {
            let n = RealExportFs.write_once(file, &bytes[..bytes.len().min(3)], offset)?;
            chunks_ref.lock().unwrap().push(n);
            Ok(n)
        }));
        write_export_with(fault, &target, b"abcdefgh", None).unwrap();
        assert_eq!(*chunks.lock().unwrap(), vec![3, 3, 2]);
        assert_eq!(fs::read_to_string(&target).unwrap(), "abcdefgh");

        let mut zero_fault = FaultFs::new();
        zero_fault.write_hook = Some(Box::new(|_, _, _| Ok(0)));
        let err = write_export_with(zero_fault, &target, b"next-version", None).unwrap_err();
        assert!(err.format_message().to_lowercase().contains("no progress"));
        assert_eq!(fs::read_to_string(&target).unwrap(), "abcdefgh");
        assert_eq!(dir.entries(), vec!["short.md"]);

        let mut overflow_fault = FaultFs::new();
        overflow_fault.write_hook = Some(Box::new(|_, bytes, _| Ok(bytes.len() + 1)));
        let err = write_export_with(overflow_fault, &target, b"next-version", None).unwrap_err();
        assert!(err.format_message().contains("Invalid bytesWritten"));
        assert_eq!(fs::read_to_string(&target).unwrap(), "abcdefgh");
        assert_eq!(dir.entries(), vec!["short.md"]);
    }

    #[test]
    fn fails_closed_on_exdev_rename_without_truncating_or_leaking_temp() {
        let dir = TempDir::new("exdev");
        let target = dir.join("notes.md");
        fs::write(&target, "original").unwrap();

        let rename_calls = Arc::new(AtomicU64::new(0));
        let rename_calls_ref = Arc::clone(&rename_calls);
        let mut fault = FaultFs::new();
        fault.is_windows_override = Some(true);
        fault.rename_hook = Some(Box::new(move |_, _| {
            rename_calls_ref.fetch_add(1, Ordering::Relaxed);
            Err(ExportWriteError::code("EXDEV", "rename"))
        }));

        let err = write_export_with(fault, &target, b"replacement", None).unwrap_err();
        assert_eq!(err.code, "EXDEV");
        assert_eq!(rename_calls.load(Ordering::Relaxed), 1);
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
        assert_eq!(dir.entries(), vec!["notes.md"]);
    }

    #[test]
    fn retries_transient_windows_rename_locks_and_cleans_up_when_exhausted() {
        let dir = TempDir::new("win-rename");
        let target = dir.join("notes.md");
        fs::write(&target, "original").unwrap();

        let attempts = Arc::new(AtomicU64::new(0));
        let attempts_ref = Arc::clone(&attempts);
        let mut fault = FaultFs::new();
        fault.is_windows_override = Some(true);
        fault.rename_hook = Some(Box::new(move |from, to| {
            let n = attempts_ref.fetch_add(1, Ordering::Relaxed) + 1;
            if n <= 2 {
                return Err(ExportWriteError::code("EBUSY", "rename"));
            }
            RealExportFs.rename(from, to)
        }));

        let mut stream = ActiveExportStream::open(fault, &target, None).unwrap();
        stream.write_chunk(b"updated-on-retry", None).unwrap();
        stream.commit(None).unwrap();
        assert_eq!(attempts.load(Ordering::Relaxed), 3);
        assert_eq!(
            stream.fs_mut().sleeps,
            vec![Duration::from_millis(20), Duration::from_millis(40)]
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "updated-on-retry");
        assert_eq!(dir.entries(), vec!["notes.md"]);

        let exhausted = Arc::new(AtomicU64::new(0));
        let exhausted_ref = Arc::clone(&exhausted);
        let mut fault = FaultFs::new();
        fault.is_windows_override = Some(true);
        fault.rename_hook = Some(Box::new(move |_, _| {
            exhausted_ref.fetch_add(1, Ordering::Relaxed);
            Err(ExportWriteError::code("EPERM", "rename"))
        }));
        let err = write_export_with(fault, &target, b"never-lands", None).unwrap_err();
        assert_eq!(err.code, "EPERM");
        assert_eq!(exhausted.load(Ordering::Relaxed), 6);
        assert_eq!(fs::read_to_string(&target).unwrap(), "updated-on-retry");
        assert_eq!(dir.entries(), vec!["notes.md"]);

        // Non-Windows platforms fail fast without transient retries.
        let unix_attempts = Arc::new(AtomicU64::new(0));
        let unix_attempts_ref = Arc::clone(&unix_attempts);
        let mut fault = FaultFs::new();
        fault.is_windows_override = Some(false);
        fault.rename_hook = Some(Box::new(move |_, _| {
            unix_attempts_ref.fetch_add(1, Ordering::Relaxed);
            Err(ExportWriteError::code("EBUSY", "rename"))
        }));
        let err = write_export_with(fault, &target, b"no-retry", None).unwrap_err();
        assert_eq!(err.code, "EBUSY");
        assert_eq!(unix_attempts.load(Ordering::Relaxed), 1);
        assert_eq!(dir.entries(), vec!["notes.md"]);
    }

    #[test]
    fn retries_temp_creation_on_eexist_collision_without_clobbering() {
        let dir = TempDir::new("collision");
        let target = dir.join("notes.md");
        let colliding = dir.join(".kettu-export-deadbeef.tmp");
        fs::write(&target, "original").unwrap();
        fs::write(&colliding, "do-not-touch").unwrap();

        let mut fault = FaultFs::new();
        fault.tokens = VecDeque::from(["deadbeef".to_string(), "cafebabe".to_string()]);
        write_export_with(fault, &target, b"fresh", None).unwrap();

        assert_eq!(fs::read_to_string(&target).unwrap(), "fresh");
        assert_eq!(fs::read_to_string(&colliding).unwrap(), "do-not-touch");
        assert_eq!(
            dir.entries(),
            vec![".kettu-export-deadbeef.tmp", "notes.md"]
        );

        // Exhausting all 8 temp-name attempts returns EEXIST cleanly.
        let mut exhaust = FaultFs::new();
        exhaust.tokens = VecDeque::from(vec!["deadbeef".to_string(); 8]);
        let err = write_export_with(exhaust, &target, b"fail", None).unwrap_err();
        assert_eq!(err.code, "EEXIST");
        assert_eq!(fs::read_to_string(&target).unwrap(), "fresh");
    }

    #[test]
    fn preserves_hard_linked_targets_on_failure_and_replaces_atomically_on_success() {
        let dir = TempDir::new("hardlink");
        let target = dir.join("notes.md");
        let peer = dir.join("notes-hardlink.md");
        fs::write(&target, "original").unwrap();
        fs::hard_link(&target, &peer).unwrap();

        let mut fault = FaultFs::new();
        fault.write_hook = Some(Box::new(|file, bytes, offset| {
            let start = offset.unwrap_or(0);
            if start >= 4096 {
                return Err(ExportWriteError::code("EFBIG", "write"));
            }
            let allow = (4096 - start) as usize;
            RealExportFs.write_once(file, &bytes[..bytes.len().min(allow)], offset)
        }));
        let err = write_export_with(fault, &target, &vec![b'a'; 8192], None).unwrap_err();
        assert_eq!(err.code, "EFBIG");
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
        assert_eq!(fs::read_to_string(&peer).unwrap(), "original");

        write_export_with(RealExportFs, &target, b"new-export", None).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new-export");
        assert_eq!(fs::read_to_string(&peer).unwrap(), "original");
        assert_eq!(dir.entries(), vec!["notes-hardlink.md", "notes.md"]);
    }

    #[cfg(unix)]
    #[test]
    fn follows_symlinks_to_stage_beside_real_target_and_replaces_dangling_symlinks() {
        let dir = TempDir::new("symlink");
        let link_dir = dir.join("links");
        let real_dir = dir.join("real");
        fs::create_dir(&link_dir).unwrap();
        fs::create_dir(&real_dir).unwrap();

        let real_file = real_dir.join("actual.md");
        let sym_file = link_dir.join("notes.md");
        fs::write(&real_file, "original-real").unwrap();
        std::os::unix::fs::symlink(&real_file, &sym_file).unwrap();

        let mut fault = FaultFs::new();
        fault.write_hook = Some(Box::new(|_, _, _| {
            Err(ExportWriteError::code("EFBIG", "write"))
        }));
        let mut stream = ActiveExportStream::open(fault, &sym_file, None).unwrap();
        assert_eq!(
            stream.fs_mut().opened_temps[0].parent(),
            Some(real_dir.as_path())
        );
        let err = stream.write_chunk(&vec![b'a'; 8192], None).unwrap_err();
        assert_eq!(err.code, "EFBIG");
        assert!(
            fs::symlink_metadata(&sym_file)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&real_file).unwrap(), "original-real");
        assert_eq!(fs::read_dir(&real_dir).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&link_dir).unwrap().count(), 1);

        write_export_with(RealExportFs, &sym_file, b"updated-real", None).unwrap();
        assert!(
            fs::symlink_metadata(&sym_file)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&real_file).unwrap(), "updated-real");
        assert_eq!(fs::read_to_string(&sym_file).unwrap(), "updated-real");

        // Dangling symlink is atomically replaced by a regular file.
        let dangling = link_dir.join("dangling.md");
        std::os::unix::fs::symlink(real_dir.join("missing.md"), &dangling).unwrap();
        write_export_with(RealExportFs, &dangling, b"from-dangling", None).unwrap();
        assert!(fs::symlink_metadata(&dangling).unwrap().is_file());
        assert_eq!(fs::read_to_string(&dangling).unwrap(), "from-dangling");

        // Symlink to a directory is rejected with EISDIR.
        let sym_to_dir = link_dir.join("to-dir");
        std::os::unix::fs::symlink(&real_dir, &sym_to_dir).unwrap();
        let err = write_export_with(RealExportFs, &sym_to_dir, b"body", None).unwrap_err();
        assert_eq!(err.code, "EISDIR");
    }

    #[test]
    fn rejects_directory_targets_with_eisdir_before_creating_temp() {
        let dir = TempDir::new("eisdir");
        let folder = dir.join("notes.md");
        fs::create_dir(&folder).unwrap();

        let fault = FaultFs::new();
        let err = match ActiveExportStream::try_open(fault, &folder, None) {
            Ok(_) => panic!("expected EISDIR"),
            Err((fault, err)) => {
                assert!(fault.opened_temps.is_empty());
                err
            }
        };
        assert_eq!(err.code, "EISDIR");
        assert_eq!(dir.entries(), vec!["notes.md"]);
    }

    #[test]
    fn preserves_posix_mode_tolerates_unsupported_fchmod_and_aborts_on_real_error() {
        let dir = TempDir::new("mode");
        let target = dir.join("private.md");
        fs::write(&target, "secret").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
            write_export_with(RealExportFs, &target, b"updated-secret", None).unwrap();
            assert_eq!(
                fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        // Unsupported fchmod error codes are tolerated across all platforms.
        for code in ["EPERM", "ENOTSUP", "EOPNOTSUPP", "EINVAL", "ENOSYS"] {
            let mut fault = FaultFs::new();
            fault.is_windows_override = Some(false);
            fault.lstat_hook = Some(Box::new(|_| {
                Ok(EntryInfo {
                    kind: EntryKind::File,
                    mode: Some(0o600),
                })
            }));
            fault.chmod_hook = Some(Box::new(move |_, _| {
                Err(ExportWriteError::code(code, "fchmod"))
            }));
            write_export_with(fault, &target, b"updated-on-9p", None).unwrap();
            assert_eq!(fs::read_to_string(&target).unwrap(), "updated-on-9p");
        }

        // Real I/O error from fchmod aborts and cleans up temp file.
        let mut fault = FaultFs::new();
        fault.is_windows_override = Some(false);
        fault.lstat_hook = Some(Box::new(|_| {
            Ok(EntryInfo {
                kind: EntryKind::File,
                mode: Some(0o600),
            })
        }));
        fault.chmod_hook = Some(Box::new(|_, _| {
            Err(ExportWriteError::code("EIO", "fchmod"))
        }));
        let err = write_export_with(fault, &target, b"must-fail", None).unwrap_err();
        assert_eq!(err.code, "EIO");
        assert_eq!(fs::read_to_string(&target).unwrap(), "updated-on-9p");
        assert_eq!(dir.entries(), vec!["private.md"]);

        // Windows skips fchmod entirely.
        let chmod_called = Arc::new(AtomicBool::new(false));
        let chmod_called_ref = Arc::clone(&chmod_called);
        let mut win_fault = FaultFs::new();
        win_fault.is_windows_override = Some(true);
        win_fault.lstat_hook = Some(Box::new(|_| {
            Ok(EntryInfo {
                kind: EntryKind::File,
                mode: Some(0o600),
            })
        }));
        win_fault.chmod_hook = Some(Box::new(move |_, _| {
            chmod_called_ref.store(true, Ordering::Relaxed);
            Err(ExportWriteError::code("EIO", "fchmod"))
        }));
        write_export_with(win_fault, &target, b"windows-ok", None).unwrap();
        assert!(!chmod_called.load(Ordering::Relaxed));
        assert_eq!(fs::read_to_string(&target).unwrap(), "windows-ok");
    }

    #[test]
    fn writes_long_utf8_names_and_handles_concurrent_overwrites() {
        let dir = TempDir::new("long-concurrent");
        let long_name = format!("{}.md", "\u{4f1a}\u{8bdd}".repeat(38));
        let long_target = dir.join(&long_name);
        fs::write(&long_target, "original").unwrap();
        write_export_with(RealExportFs, &long_target, b"updated-long", None).unwrap();
        assert_eq!(fs::read_to_string(&long_target).unwrap(), "updated-long");

        let concurrent = dir.join("concurrent.md");
        fs::write(&concurrent, "initial").unwrap();
        let payload_a = vec![b'A'; 32_768];
        let payload_b = vec![b'B'; 32_768];
        let barrier = std::sync::Barrier::new(2);
        thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                write_export_with(RealExportFs, &concurrent, &payload_a, None).unwrap();
            });
            scope.spawn(|| {
                barrier.wait();
                write_export_with(RealExportFs, &concurrent, &payload_b, None).unwrap();
            });
        });
        let final_bytes = fs::read(&concurrent).unwrap();
        assert!(final_bytes == payload_a || final_bytes == payload_b);
        assert_eq!(fs::read_dir(&dir.path).unwrap().count(), 2);
    }

    #[test]
    fn copy_preserves_target_on_faults_handles_large_bounded_copy_and_self_copy() {
        let dir = TempDir::new("copy");
        let source = dir.join("source.bin");
        let target = dir.join("target.bin");
        fs::write(&source, vec![b'S'; 8192]).unwrap();
        fs::write(&target, "original-target").unwrap();

        // Mid-copy write failure preserves target and cleans temp.
        let mut fault = FaultFs::new();
        fault.write_hook = Some(Box::new(|file, bytes, offset| {
            let start = offset.unwrap_or(0);
            if start >= 4096 {
                return Err(ExportWriteError::code("EFBIG", "write"));
            }
            let allow = (4096 - start) as usize;
            RealExportFs.write_once(file, &bytes[..bytes.len().min(allow)], offset)
        }));
        let err = copy_export_with(fault, &source, &target, None).unwrap_err();
        assert_eq!(err.code, "EFBIG");
        assert_eq!(fs::read_to_string(&target).unwrap(), "original-target");
        assert_eq!(dir.entries(), vec!["source.bin", "target.bin"]);

        // Mid-copy read failure preserves target and cleans temp.
        let read_calls = Arc::new(AtomicU64::new(0));
        let read_calls_ref = Arc::clone(&read_calls);
        let mut fault = FaultFs::new();
        fault.read_hook = Some(Box::new(move |file, buf| {
            let n = read_calls_ref.fetch_add(1, Ordering::Relaxed) + 1;
            if n == 2 {
                return Err(ExportWriteError::code("EIO", "read"));
            }
            let cap = buf.len().min(1024);
            RealExportFs.read_once(file, &mut buf[..cap])
        }));
        let err = copy_export_with(fault, &source, &target, None).unwrap_err();
        assert_eq!(err.code, "EIO");
        assert_eq!(fs::read_to_string(&target).unwrap(), "original-target");
        assert_eq!(dir.entries(), vec!["source.bin", "target.bin"]);

        // Missing source fails with ENOENT before touching target.
        let missing = dir.join("missing.bin");
        let err = copy_export_with(RealExportFs, &missing, &target, None).unwrap_err();
        assert_eq!(err.code, "ENOENT");
        assert_eq!(fs::read_to_string(&target).unwrap(), "original-target");

        // Directory source fails with EISDIR before creating temp.
        let src_dir = dir.join("src-dir");
        fs::create_dir(&src_dir).unwrap();
        let err = copy_export_with(RealExportFs, &src_dir, &target, None).unwrap_err();
        assert_eq!(err.code, "EISDIR");

        // Multi-chunk copy larger than COPY_BUFFER_BYTES (bounded-memory loop).
        let large_size = COPY_BUFFER_BYTES * 3 + 137;
        let large_data: Vec<u8> = (0..large_size).map(|i| (i % 251) as u8).collect();
        fs::write(&source, &large_data).unwrap();
        copy_export_with(RealExportFs, &source, &target, None).unwrap();
        assert_eq!(fs::read(&target).unwrap(), large_data);

        // Copying a file onto itself succeeds without truncating source data.
        copy_export_with(RealExportFs, &target, &target, None).unwrap();
        assert_eq!(fs::read(&target).unwrap(), large_data);
        assert_eq!(dir.entries(), vec!["source.bin", "src-dir", "target.bin"]);
    }

    #[test]
    fn stream_cleans_up_on_abort_drop_and_mid_stream_error() {
        let dir = TempDir::new("stream");
        let target = dir.join("stream.bin");
        fs::write(&target, "original-stream").unwrap();

        // Explicit abort removes temp and preserves target.
        let mut stream = ActiveExportStream::open(RealExportFs, &target, None).unwrap();
        stream.write_chunk(b"part-1", None).unwrap();
        stream.abort();
        assert_eq!(stream.commit(None).unwrap_err().code, "EBADF");
        assert_eq!(fs::read_to_string(&target).unwrap(), "original-stream");
        assert_eq!(dir.entries(), vec!["stream.bin"]);

        // Drop without commit removes temp automatically.
        {
            let mut stream = ActiveExportStream::open(RealExportFs, &target, None).unwrap();
            stream.write_chunk(b"uncommitted", None).unwrap();
        }
        assert_eq!(fs::read_to_string(&target).unwrap(), "original-stream");
        assert_eq!(dir.entries(), vec!["stream.bin"]);

        // Multi-chunk commit succeeds atomically.
        let shared = Arc::new(StreamShared::new(
            ActiveExportStream::open(RealExportFs, &target, None).unwrap(),
            Arc::new(AtomicBool::new(false)),
        ));
        let js_handle = NativeExportStream {
            inner: Arc::clone(&shared),
        };
        shared.write_chunk(b"alpha-").unwrap();
        // A queued task still owns the stream after its JS handle is collected.
        drop(js_handle);
        shared.write_chunk(b"").unwrap();
        shared.write_chunk(b"beta").unwrap();
        assert_eq!(shared.bytes_written.load(Ordering::Acquire), 10);
        shared.commit().unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "alpha-beta");
        assert_eq!(dir.entries(), vec!["stream.bin"]);
    }

    #[test]
    fn cancellation_aborts_write_copy_stream_and_rename_with_cleanup() {
        let dir = TempDir::new("cancel");
        let source = dir.join("source.bin");
        let target = dir.join("target.bin");
        fs::write(&source, vec![b'X'; COPY_BUFFER_BYTES * 2]).unwrap();
        fs::write(&target, "original").unwrap();

        // Pre-cancelled write never touches target.
        let cancelled = AtomicBool::new(true);
        let err = write_export_with(RealExportFs, &target, b"never", Some(&cancelled)).unwrap_err();
        assert_eq!(err.code, "ABORT_ERR");
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
        assert_eq!(dir.entries(), vec!["source.bin", "target.bin"]);

        // Mid-write cancellation across multiple WRITE_CHUNK_BYTES slices cleans temp.
        let cancel_mid_write = Arc::new(AtomicBool::new(false));
        let cancel_ref = Arc::clone(&cancel_mid_write);
        let mut fault = FaultFs::new();
        fault.write_hook = Some(Box::new(move |file, bytes, offset| {
            let n = RealExportFs.write_once(file, bytes, offset)?;
            cancel_ref.store(true, Ordering::Release);
            Ok(n)
        }));
        let big = vec![b'Z'; WRITE_CHUNK_BYTES + 64];
        let err = write_export_with(fault, &target, &big, Some(&cancel_mid_write)).unwrap_err();
        assert_eq!(err.code, "ABORT_ERR");
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
        assert_eq!(dir.entries(), vec!["source.bin", "target.bin"]);

        // Mid-copy cancellation cleans temp and closes source.
        let cancel_mid_copy = Arc::new(AtomicBool::new(false));
        let cancel_ref = Arc::clone(&cancel_mid_copy);
        let mut fault = FaultFs::new();
        fault.read_hook = Some(Box::new(move |file, buf| {
            let n = RealExportFs.read_once(file, buf)?;
            cancel_ref.store(true, Ordering::Release);
            Ok(n)
        }));
        let err = copy_export_with(fault, &source, &target, Some(&cancel_mid_copy)).unwrap_err();
        assert_eq!(err.code, "ABORT_ERR");
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
        assert_eq!(dir.entries(), vec!["source.bin", "target.bin"]);

        // Cancellation during Windows transient rename retries cleans up temp and stops retrying.
        let cancel_rename = Arc::new(AtomicBool::new(false));
        let cancel_ref = Arc::clone(&cancel_rename);
        let attempts = Arc::new(AtomicU64::new(0));
        let attempts_ref = Arc::clone(&attempts);
        let mut fault = FaultFs::new();
        fault.is_windows_override = Some(true);
        fault.rename_hook = Some(Box::new(move |_, _| {
            attempts_ref.fetch_add(1, Ordering::Relaxed);
            cancel_ref.store(true, Ordering::Release);
            Err(ExportWriteError::code("EBUSY", "rename"))
        }));
        let err = write_export_with(fault, &target, b"cancelled-rename", Some(&cancel_rename))
            .unwrap_err();
        assert_eq!(err.code, "ABORT_ERR");
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
        assert_eq!(dir.entries(), vec!["source.bin", "target.bin"]);
    }

    #[test]
    fn special_target_writes_directly_without_temp_or_unlink_on_error() {
        let dir = TempDir::new("special");
        let target = dir.join("device.out");
        fs::write(&target, "existing").unwrap();

        let mut fault = FaultFs::new();
        fault.lstat_hook = Some(Box::new(|_| {
            Ok(EntryInfo {
                kind: EntryKind::Other,
                mode: None,
            })
        }));
        let mut stream = ActiveExportStream::open(fault, &target, None).unwrap();
        assert!(stream.fs_mut().opened_temps.is_empty());
        stream.write_chunk(b"streamed-to-special", None).unwrap();
        stream.commit(None).unwrap();
        assert!(stream.fs_mut().unlinked.is_empty());
        assert_eq!(fs::read_to_string(&target).unwrap(), "streamed-to-special");

        // Error on a special file must NOT unlink the special file itself.
        let mut err_fault = FaultFs::new();
        err_fault.lstat_hook = Some(Box::new(|_| {
            Ok(EntryInfo {
                kind: EntryKind::Other,
                mode: None,
            })
        }));
        err_fault.write_hook = Some(Box::new(|_, _, _| {
            Err(ExportWriteError::code("EPIPE", "write"))
        }));
        let mut stream = ActiveExportStream::open(err_fault, &target, None).unwrap();
        let err = stream.write_chunk(b"broken", None).unwrap_err();
        assert_eq!(err.code, "EPIPE");
        assert!(stream.fs_mut().unlinked.is_empty());
        assert!(target.exists());
    }

    #[test]
    fn errors_never_leak_sensitive_values_and_tasks_are_send() {
        let err = ExportWriteError::from_io(
            "write",
            &std::io::Error::new(std::io::ErrorKind::PermissionDenied, "secret=TOP_SECRET"),
        );
        let msg = err.format_message();
        assert_eq!(msg, "EACCES: permission denied, write");
        assert!(!msg.contains("TOP_SECRET"));

        fn assert_send<T: Send>() {}
        assert_send::<WriteExportFileTask>();
        assert_send::<CopyExportFileTask>();
        assert_send::<OpenExportStreamTask>();
        assert_send::<WriteExportChunkTask>();
        assert_send::<CommitExportStreamTask>();
        assert_send::<AbortExportStreamTask>();
        assert_send::<NativeExportStream>();
        assert_send::<ExportWriteCancel>();
    }
}
