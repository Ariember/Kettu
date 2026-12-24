//! Streaming ZIP and ZIP64 archive collector and writer for remote-host transfers.
//!
//! Collects files and directories without following nested symlinks or Windows reparse
//! points, enforces strict depth (64) and entry-count (100,000) limits, and streams
//! STORE + Data Descriptor + UTF-8 ZIP/ZIP64 chunks directly from disk on Tokio's
//! blocking pool with constant ~64 KiB chunk memory, natural pull-based backpressure,
//! and immediate cancellation/handle cleanup.

mod collect;
mod format;

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crc32fast::Hasher;
use napi::Status;
use napi::bindgen_prelude::{Buffer, Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use tokio::sync::Mutex as AsyncMutex;

use crate::file_io::platform::{EntryKind, fstat_file, lstat_path};
use crate::file_io::read::open_resolved_file;

use collect::{
    CollectAction, CollectorEngine, DirChild, InputTarget, ResolvedEntry, StatKind, TargetSource,
    build_zip_input_targets_impl, collect_zip_entries_native,
};
use format::{
    CentralDirRecord, UTF8_AND_DATA_DESCRIPTOR_FLAGS, UTF8_ONLY_FLAGS, ZIP64_SIZE_LIMIT,
    dos_datetime_from_ms, write_central_header, write_data_descriptor, write_local_header,
    write_zip_end_records,
};

const CHUNK_BYTES: usize = 64 * 1024;
const MAX_SAFE_JS_INT_F64: f64 = 9_007_199_254_740_991.0;

use crate::file_io::platform::os_error_code as zip_os_error_code;

#[derive(Debug, Clone)]
enum ZipStreamError {
    Cancelled,
    Archive {
        code: String,
        archive_path: String,
        message: String,
    },
    InvalidArg(String),
    Internal(String),
}

impl ZipStreamError {
    fn archive(
        code: impl Into<String>,
        archive_path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::Archive {
            code: code.into(),
            archive_path: archive_path.into(),
            message: message.into(),
        }
    }

    fn invalid_arg(message: impl Into<String>) -> Self {
        Self::InvalidArg(message.into())
    }

    fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    fn read_file_failed(code: &str, archive_path: &str) -> Self {
        Self::archive(
            code,
            archive_path,
            format!("Failed to read file \"{archive_path}\" ({code})"),
        )
    }

    fn into_napi(self) -> Error {
        // Error payloads include only sanitized archive paths and errno codes, never raw
        // host filesystem paths or file contents.
        match self {
            Self::Cancelled => Error::from_reason("ZIP_STREAM_CANCELLED:Archive cancelled"),
            Self::Archive {
                code,
                archive_path,
                message,
            } => {
                let payload = serde_json::json!({
                    "code": code,
                    "archivePath": archive_path,
                    "message": message,
                });
                Error::from_reason(format!("ZIP_STREAM_ERR:{payload}"))
            }
            Self::InvalidArg(msg) => {
                Error::new(Status::InvalidArg, format!("ZIP_STREAM_INVALID_ARG:{msg}"))
            }
            Self::Internal(msg) => Error::from_reason(format!("ZIP_STREAM_INTERNAL:{msg}")),
        }
    }
}

fn parse_non_negative_u64(value: f64, label: &str) -> std::result::Result<u64, ZipStreamError> {
    if !value.is_finite() || value < 0.0 || value > MAX_SAFE_JS_INT_F64 || value.fract() != 0.0 {
        return Err(ZipStreamError::invalid_arg(format!(
            "Invalid {label} value for ZIP record"
        )));
    }
    Ok(value as u64)
}

fn checked_add_u64(
    lhs: u64,
    rhs: u64,
    archive_path: &str,
) -> std::result::Result<u64, ZipStreamError> {
    lhs.checked_add(rhs).ok_or_else(|| {
        ZipStreamError::archive(
            "EFBIG",
            archive_path,
            format!("Archive offset overflow at \"{archive_path}\""),
        )
    })
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeZipTargetSource {
    pub fs_path: String,
    pub resolved_path: String,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeZipInputTarget {
    pub fs_path: String,
    pub archive_name: String,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeZipResolvedEntry {
    pub archive_path: String,
    pub fs_path: Option<String>,
    pub mtime_ms: f64,
    pub size: f64,
}

impl From<ResolvedEntry> for NativeZipResolvedEntry {
    fn from(entry: ResolvedEntry) -> Self {
        Self {
            archive_path: entry.archive_path,
            fs_path: entry.fs_path,
            mtime_ms: entry.mtime_ms,
            size: entry.size as f64,
        }
    }
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeZipStreamEntryInput {
    pub archive_path: String,
    pub fs_path: Option<String>,
    pub mtime_ms: f64,
    pub size: f64,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeZipCollectStep {
    pub kind: String,
    pub fs_path: Option<String>,
    pub archive_path: Option<String>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeZipDirChild {
    pub name: String,
    pub is_symlink: bool,
}

#[napi(object)]
pub struct NativeZipCentralRecord {
    pub name_bytes: Buffer,
    pub flags: u32,
    pub dos_time: u32,
    pub dos_date: u32,
    pub crc32: u32,
    pub size: f64,
    pub local_header_offset: f64,
    pub is_dir: bool,
    pub zip64: Option<bool>,
}

#[napi]
pub fn zip_stream_build_targets(
    sources: Vec<NativeZipTargetSource>,
    is_win32: bool,
    case_insensitive: bool,
) -> Vec<NativeZipInputTarget> {
    let mapped = sources
        .into_iter()
        .map(|s| TargetSource {
            fs_path: s.fs_path,
            resolved_path: s.resolved_path,
        })
        .collect();
    build_zip_input_targets_impl(mapped, is_win32, case_insensitive)
        .into_iter()
        .map(|t| NativeZipInputTarget {
            fs_path: t.fs_path,
            archive_name: t.archive_name,
        })
        .collect()
}

#[napi]
pub struct NativeZipCollectCancel {
    cancelled: Arc<AtomicBool>,
    started: AtomicBool,
}

#[napi]
impl NativeZipCollectCancel {
    #[napi]
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    #[napi]
    pub fn collect<'env>(
        &self,
        env: &'env Env,
        targets: Vec<NativeZipInputTarget>,
        is_windows: Option<bool>,
    ) -> Result<PromiseRaw<'env, Vec<NativeZipResolvedEntry>>> {
        if self.started.swap(true, Ordering::AcqRel) {
            return Err(
                ZipStreamError::invalid_arg("ZIP collect handle has already been used").into_napi(),
            );
        }
        let cancelled = Arc::clone(&self.cancelled);
        let windows = is_windows.unwrap_or(cfg!(windows));
        let mapped: Vec<InputTarget> = targets
            .into_iter()
            .map(|t| InputTarget {
                fs_path: t.fs_path,
                archive_name: t.archive_name,
            })
            .collect();
        env.spawn_future(async move {
            if cancelled.load(Ordering::Acquire) {
                return Err(ZipStreamError::Cancelled.into_napi());
            }
            let entries = tokio::task::spawn_blocking(move || {
                collect_zip_entries_native(mapped, windows, &cancelled)
            })
            .await
            .map_err(|_| ZipStreamError::internal("ZIP collect worker task failed").into_napi())?
            .map_err(ZipStreamError::into_napi)?;
            Ok(entries
                .into_iter()
                .map(NativeZipResolvedEntry::from)
                .collect())
        })
    }
}

#[napi]
pub fn create_zip_collect_cancel() -> NativeZipCollectCancel {
    NativeZipCollectCancel {
        cancelled: Arc::new(AtomicBool::new(false)),
        started: AtomicBool::new(false),
    }
}

#[napi]
pub struct NativeZipCollectSession {
    engine: CollectorEngine,
}

#[napi]
impl NativeZipCollectSession {
    #[napi]
    pub fn next_step(&mut self) -> Result<NativeZipCollectStep> {
        let action = self
            .engine
            .next_action()
            .map_err(ZipStreamError::into_napi)?;
        Ok(match action {
            CollectAction::Stat {
                fs_path,
                archive_path,
            } => NativeZipCollectStep {
                kind: "stat".to_string(),
                fs_path: Some(fs_path),
                archive_path: Some(archive_path),
            },
            CollectAction::Lstat {
                fs_path,
                archive_path,
            } => NativeZipCollectStep {
                kind: "lstat".to_string(),
                fs_path: Some(fs_path),
                archive_path: Some(archive_path),
            },
            CollectAction::ReadDir {
                fs_path,
                archive_path,
            } => NativeZipCollectStep {
                kind: "readdir".to_string(),
                fs_path: Some(fs_path),
                archive_path: Some(archive_path),
            },
            CollectAction::Done => NativeZipCollectStep {
                kind: "done".to_string(),
                fs_path: None,
                archive_path: None,
            },
        })
    }

    #[napi]
    pub fn provide_stat(&mut self, kind: String, mtime_ms: f64, size: f64) -> Result<()> {
        let parsed = match kind.as_str() {
            "file" => StatKind::File,
            "directory" => StatKind::Directory,
            "symlink" => StatKind::Symlink,
            "other" => StatKind::Other,
            _ => {
                return Err(ZipStreamError::invalid_arg("Invalid ZIP stat kind").into_napi());
            }
        };
        let size = parse_non_negative_u64(size, "size").map_err(ZipStreamError::into_napi)?;
        self.engine
            .feed_stat(parsed, mtime_ms, size)
            .map_err(ZipStreamError::into_napi)
    }

    #[napi]
    pub fn provide_stat_error(&mut self, code: String) -> Result<()> {
        self.engine
            .feed_stat_error(&code)
            .map_err(ZipStreamError::into_napi)
    }

    #[napi]
    pub fn provide_readdir(&mut self, children: Vec<NativeZipDirChild>) -> Result<()> {
        let mapped = children
            .into_iter()
            .map(|c| DirChild {
                name: c.name,
                is_symlink: c.is_symlink,
            })
            .collect();
        self.engine
            .feed_readdir(mapped)
            .map_err(ZipStreamError::into_napi)
    }

    #[napi]
    pub fn provide_readdir_error(&mut self, code: String) -> Result<()> {
        self.engine
            .feed_readdir_error(&code)
            .map_err(ZipStreamError::into_napi)
    }

    #[napi]
    pub fn finish(&mut self) -> Vec<NativeZipResolvedEntry> {
        self.engine
            .finish()
            .into_iter()
            .map(NativeZipResolvedEntry::from)
            .collect()
    }
}

#[napi]
pub fn create_zip_collect_session(
    targets: Vec<NativeZipInputTarget>,
    is_windows: Option<bool>,
) -> NativeZipCollectSession {
    let windows = is_windows.unwrap_or(cfg!(windows));
    let mapped = targets
        .into_iter()
        .map(|t| InputTarget {
            fs_path: t.fs_path,
            archive_name: t.archive_name,
        })
        .collect();
    NativeZipCollectSession {
        engine: CollectorEngine::new(mapped, windows),
    }
}

#[napi]
pub fn zip_stream_build_data_descriptor(crc32: u32, size: f64, zip64: bool) -> Result<Buffer> {
    let size_u64 = parse_non_negative_u64(size, "size").map_err(ZipStreamError::into_napi)?;
    if !zip64 && size_u64 >= ZIP64_SIZE_LIMIT {
        return Err(ZipStreamError::invalid_arg("Size requires a ZIP64 descriptor").into_napi());
    }
    let mut out = Vec::new();
    write_data_descriptor(&mut out, crc32, size_u64, zip64);
    Ok(Buffer::from(out))
}

#[napi]
pub fn zip_stream_build_central_header(record: NativeZipCentralRecord) -> Result<Buffer> {
    let size = parse_non_negative_u64(record.size, "size").map_err(ZipStreamError::into_napi)?;
    let local_header_offset =
        parse_non_negative_u64(record.local_header_offset, "localHeaderOffset")
            .map_err(ZipStreamError::into_napi)?;
    let rec = CentralDirRecord {
        name_bytes: record.name_bytes.as_ref().to_vec(),
        flags: (record.flags & 0xffff) as u16,
        dos_time: (record.dos_time & 0xffff) as u16,
        dos_date: (record.dos_date & 0xffff) as u16,
        crc32: record.crc32,
        size,
        local_header_offset,
        is_dir: record.is_dir,
        zip64: record.zip64.unwrap_or(false),
    };
    let mut out = Vec::new();
    write_central_header(&mut out, &rec).map_err(ZipStreamError::into_napi)?;
    Ok(Buffer::from(out))
}

#[napi]
pub fn zip_stream_build_end_records(
    entry_count: f64,
    central_size: f64,
    central_offset: f64,
    force_zip64: Option<bool>,
) -> Result<Buffer> {
    let count =
        parse_non_negative_u64(entry_count, "entryCount").map_err(ZipStreamError::into_napi)?;
    let cd_size =
        parse_non_negative_u64(central_size, "centralSize").map_err(ZipStreamError::into_napi)?;
    let cd_offset = parse_non_negative_u64(central_offset, "centralOffset")
        .map_err(ZipStreamError::into_napi)?;
    let mut out = Vec::new();
    write_zip_end_records(
        &mut out,
        count,
        cd_size,
        cd_offset,
        force_zip64.unwrap_or(false),
    )
    .map_err(ZipStreamError::into_napi)?;
    Ok(Buffer::from(out))
}

enum StreamStage {
    NextEntry {
        index: usize,
    },
    ReadingFile {
        index: usize,
        archive_path: String,
        file: File,
        hasher: Hasher,
        size: u64,
        zip64: bool,
        local_header_offset: u64,
        dos_time: u16,
        dos_date: u16,
        name_bytes: Vec<u8>,
    },
    CentralDir {
        cd_index: usize,
        central_offset: u64,
        central_size: u64,
        used_zip64: bool,
    },
    Done,
}

fn open_stream_file(
    fs_path: &str,
    archive_path: &str,
) -> std::result::Result<File, ZipStreamError> {
    let read_error =
        |err: io::Error| ZipStreamError::read_file_failed(zip_os_error_code(&err), archive_path);
    let path = Path::new(fs_path);
    let file = open_resolved_file(path, false).map_err(read_error)?;
    let meta = fstat_file(&file).map_err(read_error)?;
    if meta.kind == EntryKind::Directory {
        return Err(ZipStreamError::read_file_failed("EISDIR", archive_path));
    }
    if meta.kind != EntryKind::File {
        return Err(ZipStreamError::read_file_failed("EINVAL", archive_path));
    }
    collect::check_canonical_path(fs_path)
        .map_err(|code| ZipStreamError::read_file_failed(code, archive_path))?;
    let current = lstat_path(path).map_err(read_error)?;
    if current.kind != EntryKind::File || meta.file_id.is_none() || current.file_id != meta.file_id
    {
        return Err(ZipStreamError::read_file_failed("ELOOP", archive_path));
    }
    Ok(file)
}

fn read_retry(
    file: &mut File,
    buf: &mut [u8],
    cancelled: &AtomicBool,
    archive_path: &str,
) -> std::result::Result<usize, ZipStreamError> {
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(ZipStreamError::Cancelled);
        }
        match file.read(buf) {
            Ok(n) => {
                if cancelled.load(Ordering::Acquire) {
                    return Err(ZipStreamError::Cancelled);
                }
                return Ok(n);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                return Err(ZipStreamError::read_file_failed(
                    zip_os_error_code(&err),
                    archive_path,
                ));
            }
        }
    }
}

struct ZipStreamState {
    entries: Vec<ResolvedEntry>,
    size_limit: u64,
    records: Vec<CentralDirRecord>,
    offset: u64,
    stage: StreamStage,
}

impl ZipStreamState {
    fn new(entries: Vec<ResolvedEntry>, size_limit: u64) -> Self {
        let cap = entries.len();
        Self {
            entries,
            size_limit,
            records: Vec::with_capacity(cap),
            offset: 0,
            stage: StreamStage::NextEntry { index: 0 },
        }
    }

    fn emit_central_dir(
        &mut self,
        mut cd_index: usize,
        central_offset: u64,
        mut central_size: u64,
        mut used_zip64: bool,
        cancelled: &AtomicBool,
    ) -> std::result::Result<Option<Vec<u8>>, ZipStreamError> {
        let mut out = Vec::new();
        while cd_index < self.records.len() && out.len() < CHUNK_BYTES {
            if (cd_index & 63) == 0 && cancelled.load(Ordering::Acquire) {
                return Err(ZipStreamError::Cancelled);
            }
            let rec = &self.records[cd_index];
            if rec.size >= ZIP64_SIZE_LIMIT || rec.local_header_offset >= ZIP64_SIZE_LIMIT {
                used_zip64 = true;
            }
            let written = write_central_header(&mut out, rec)?;
            central_size = checked_add_u64(central_size, written as u64, "")?;
            cd_index += 1;
        }
        if cd_index == self.records.len() {
            if cancelled.load(Ordering::Acquire) {
                return Err(ZipStreamError::Cancelled);
            }
            write_zip_end_records(
                &mut out,
                self.records.len() as u64,
                central_size,
                central_offset,
                used_zip64,
            )?;
            self.records.clear();
            self.stage = StreamStage::Done;
            return Ok(Some(out));
        }
        self.stage = StreamStage::CentralDir {
            cd_index,
            central_offset,
            central_size,
            used_zip64,
        };
        Ok(Some(out))
    }

    fn next_chunk(
        &mut self,
        cancelled: &AtomicBool,
    ) -> std::result::Result<Option<Vec<u8>>, ZipStreamError> {
        if cancelled.load(Ordering::Acquire) {
            self.stage = StreamStage::Done;
            return Err(ZipStreamError::Cancelled);
        }

        // Replacing with `Done` ensures any early error immediately drops open file handles.
        match std::mem::replace(&mut self.stage, StreamStage::Done) {
            StreamStage::Done => Ok(None),
            StreamStage::ReadingFile {
                index,
                archive_path,
                mut file,
                mut hasher,
                mut size,
                zip64,
                local_header_offset,
                dos_time,
                dos_date,
                name_bytes,
            } => {
                let mut buf = vec![0u8; CHUNK_BYTES];
                let read = read_retry(&mut file, &mut buf, cancelled, &archive_path)?;
                if read == 0 {
                    drop(file);
                    let crc = hasher.finalize();
                    let mut out = Vec::with_capacity(24);
                    let desc_len = write_data_descriptor(&mut out, crc, size, zip64);
                    self.offset = checked_add_u64(self.offset, desc_len as u64, &archive_path)?;
                    self.records.push(CentralDirRecord {
                        name_bytes,
                        flags: UTF8_AND_DATA_DESCRIPTOR_FLAGS,
                        dos_time,
                        dos_date,
                        crc32: crc,
                        size,
                        local_header_offset,
                        is_dir: false,
                        zip64,
                    });
                    self.stage = StreamStage::NextEntry { index: index + 1 };
                    return Ok(Some(out));
                }

                size = checked_add_u64(size, read as u64, &archive_path)?;
                if !zip64 && size >= self.size_limit {
                    return Err(ZipStreamError::archive(
                        "FILE_GREW",
                        archive_path,
                        "File reached the ZIP64 size limit during streaming",
                    ));
                }
                buf.truncate(read);
                hasher.update(&buf);
                self.offset = checked_add_u64(self.offset, read as u64, &archive_path)?;
                self.stage = StreamStage::ReadingFile {
                    index,
                    archive_path,
                    file,
                    hasher,
                    size,
                    zip64,
                    local_header_offset,
                    dos_time,
                    dos_date,
                    name_bytes,
                };
                Ok(Some(buf))
            }
            StreamStage::NextEntry { mut index } => {
                let mut out = Vec::new();
                loop {
                    if cancelled.load(Ordering::Acquire) {
                        return Err(ZipStreamError::Cancelled);
                    }
                    if index >= self.entries.len() {
                        if !out.is_empty() {
                            self.stage = StreamStage::CentralDir {
                                cd_index: 0,
                                central_offset: self.offset,
                                central_size: 0,
                                used_zip64: false,
                            };
                            return Ok(Some(out));
                        }
                        return self.emit_central_dir(0, self.offset, 0, false, cancelled);
                    }

                    let archive_path = self.entries[index].archive_path.clone();
                    let fs_path = self.entries[index].fs_path.clone();
                    let mtime_ms = self.entries[index].mtime_ms;
                    let name_bytes = archive_path.as_bytes().to_vec();
                    let (dos_time, dos_date) = dos_datetime_from_ms(mtime_ms);

                    let Some(disk_path) = fs_path else {
                        let local_header_offset = self.offset;
                        let header_len = write_local_header(
                            &mut out,
                            &name_bytes,
                            UTF8_ONLY_FLAGS,
                            dos_time,
                            dos_date,
                            &archive_path,
                            false,
                        )?;
                        self.offset =
                            checked_add_u64(self.offset, header_len as u64, &archive_path)?;
                        self.records.push(CentralDirRecord {
                            name_bytes,
                            flags: UTF8_ONLY_FLAGS,
                            dos_time,
                            dos_date,
                            crc32: 0,
                            size: 0,
                            local_header_offset,
                            is_dir: true,
                            zip64: false,
                        });
                        index += 1;
                        if out.len() >= CHUNK_BYTES {
                            self.stage = StreamStage::NextEntry { index };
                            return Ok(Some(out));
                        }
                        continue;
                    };

                    if !out.is_empty() {
                        // Flush already-emitted directory headers before attempting disk I/O.
                        self.stage = StreamStage::NextEntry { index };
                        return Ok(Some(out));
                    }

                    if u16::try_from(name_bytes.len()).is_err() {
                        return Err(ZipStreamError::archive(
                            "ENAMETOOLONG",
                            archive_path.clone(),
                            format!(
                                "Archive entry path exceeds 65,535 UTF-8 bytes at \"{archive_path}\""
                            ),
                        ));
                    }

                    let file = open_stream_file(&disk_path, &archive_path)?;
                    let zip64 = self.entries[index].size >= self.size_limit;
                    let local_header_offset = self.offset;
                    let header_len = write_local_header(
                        &mut out,
                        &name_bytes,
                        UTF8_AND_DATA_DESCRIPTOR_FLAGS,
                        dos_time,
                        dos_date,
                        &archive_path,
                        zip64,
                    )?;
                    self.offset = checked_add_u64(self.offset, header_len as u64, &archive_path)?;

                    self.stage = StreamStage::ReadingFile {
                        index,
                        archive_path,
                        file,
                        hasher: Hasher::new(),
                        size: 0,
                        zip64,
                        local_header_offset,
                        dos_time,
                        dos_date,
                        name_bytes,
                    };
                    return Ok(Some(out));
                }
            }
            StreamStage::CentralDir {
                cd_index,
                central_offset,
                central_size,
                used_zip64,
            } => self.emit_central_dir(
                cd_index,
                central_offset,
                central_size,
                used_zip64,
                cancelled,
            ),
        }
    }
}

struct ZipStreamWriterShared {
    state: AsyncMutex<Option<ZipStreamState>>,
    runtime: std::sync::OnceLock<tokio::runtime::Handle>,
    cancelled: Arc<AtomicBool>,
    closed: AtomicBool,
}

impl ZipStreamWriterShared {
    fn new(state: ZipStreamState) -> Self {
        Self {
            state: AsyncMutex::new(Some(state)),
            runtime: Default::default(),
            cancelled: Arc::new(AtomicBool::new(false)),
            closed: AtomicBool::new(false),
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.closed.store(true, Ordering::Release);
    }

    async fn next_chunk(&self) -> Result<Option<Buffer>> {
        self.runtime.get_or_init(tokio::runtime::Handle::current);
        if self.cancelled.load(Ordering::Acquire) {
            return Err(ZipStreamError::Cancelled.into_napi());
        }
        let mut guard = self.state.lock().await;
        if self.cancelled.load(Ordering::Acquire) {
            if let Some(state) = guard.take() {
                let _ = tokio::task::spawn_blocking(move || drop(state)).await;
            }
            return Err(ZipStreamError::Cancelled.into_napi());
        }
        if self.closed.load(Ordering::Acquire) {
            return Ok(None);
        }
        let Some(mut state) = guard.take() else {
            return Ok(None);
        };
        let cancelled = Arc::clone(&self.cancelled);
        let outcome = tokio::task::spawn_blocking(move || {
            let result = state.next_chunk(&cancelled);
            match result {
                Ok(Some(chunk)) => Ok((Some(state), Some(chunk))),
                Ok(None) => {
                    drop(state);
                    Ok((None, None))
                }
                Err(err) => {
                    drop(state);
                    Err(err)
                }
            }
        })
        .await;

        match outcome {
            Ok(Ok((Some(state), Some(chunk)))) => {
                *guard = Some(state);
                Ok(Some(Buffer::from(chunk)))
            }
            Ok(Ok((None, None))) => {
                self.closed.store(true, Ordering::Release);
                Ok(None)
            }
            Ok(Ok((_, chunk))) => {
                self.closed.store(true, Ordering::Release);
                Ok(chunk.map(Buffer::from))
            }
            Ok(Err(err)) => {
                self.closed.store(true, Ordering::Release);
                Err(err.into_napi())
            }
            Err(_) => {
                self.cancel();
                Err(ZipStreamError::internal("ZIP stream worker task failed").into_napi())
            }
        }
    }

    async fn close(&self) -> Result<()> {
        self.cancel();
        let mut guard = self.state.lock().await;
        if let Some(state) = guard.take() {
            tokio::task::spawn_blocking(move || drop(state))
                .await
                .map_err(|_| ZipStreamError::internal("ZIP stream close failed").into_napi())?;
        }
        Ok(())
    }
}

#[napi]
pub struct NativeZipStreamWriter {
    inner: Arc<ZipStreamWriterShared>,
}

impl Drop for ZipStreamWriterShared {
    fn drop(&mut self) {
        // The wrapper may be finalized while a read still owns the shared state.
        if let Some(runtime) = self.runtime.get()
            && let Some(state) = self.state.get_mut().take()
        {
            runtime.spawn_blocking(move || drop(state));
        }
    }
}

#[napi]
impl NativeZipStreamWriter {
    #[napi]
    pub fn next_chunk<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, Option<Buffer>>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.next_chunk().await })
    }

    #[napi]
    pub fn cancel(&self) {
        self.inner.cancel();
    }

    #[napi]
    pub fn close<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.close().await })
    }
}

#[napi]
pub fn create_zip_stream_writer(
    entries: Vec<NativeZipStreamEntryInput>,
    size_limit: Option<f64>,
) -> Result<NativeZipStreamWriter> {
    let size_limit = size_limit
        .map(|limit| parse_non_negative_u64(limit, "sizeLimit"))
        .transpose()
        .map_err(ZipStreamError::into_napi)?
        .unwrap_or(ZIP64_SIZE_LIMIT);
    if size_limit > ZIP64_SIZE_LIMIT {
        return Err(
            ZipStreamError::invalid_arg("sizeLimit exceeds the ZIP64 threshold").into_napi(),
        );
    }
    let mapped = entries
        .into_iter()
        .map(|entry| {
            Ok(ResolvedEntry {
                archive_path: entry.archive_path,
                fs_path: entry.fs_path,
                mtime_ms: entry.mtime_ms,
                size: parse_non_negative_u64(entry.size, "size")
                    .map_err(ZipStreamError::into_napi)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(NativeZipStreamWriter {
        inner: Arc::new(ZipStreamWriterShared::new(ZipStreamState::new(
            mapped, size_limit,
        ))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(prefix: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn read_u32(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    #[test]
    fn collects_and_streams_nested_files_and_empty_dirs_in_bounded_chunks() {
        let root = temp_dir("kettu-zip-stream-rs");
        let src = root.join("sample");
        fs::create_dir_all(src.join("nested").join("empty")).unwrap();
        fs::write(src.join("hello.txt"), b"hello world\n").unwrap();
        let big_payload: Vec<u8> = (0..(2 * CHUNK_BYTES + 17))
            .map(|i| ((i * 31 + 7) & 0xff) as u8)
            .collect();
        fs::write(src.join("nested").join("big.bin"), &big_payload).unwrap();

        let cancelled = AtomicBool::new(false);
        let collected = collect_zip_entries_native(
            vec![InputTarget {
                fs_path: src.to_string_lossy().into_owned(),
                archive_name: "sample".to_string(),
            }],
            cfg!(windows),
            &cancelled,
        )
        .unwrap();

        let names: Vec<&str> = collected.iter().map(|e| e.archive_path.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "sample/hello.txt",
                "sample/nested/big.bin",
                "sample/nested/empty/",
            ]
        );

        assert_eq!(collected[0].size, 12);
        assert_eq!(collected[1].size, big_payload.len() as u64);
        assert_eq!(collected[2].size, 0);
        let mut state = ZipStreamState::new(collected, ZIP64_SIZE_LIMIT);
        let mut archive = Vec::new();
        let mut chunk_count = 0usize;
        while let Some(chunk) = state.next_chunk(&cancelled).unwrap() {
            // Bounded chunk size: at most one 64 KiB read + local header/trailer framing.
            assert!(chunk.len() <= CHUNK_BYTES + 512);
            archive.extend_from_slice(&chunk);
            chunk_count += 1;
        }
        assert!(chunk_count >= 4);
        assert_eq!(read_u32(&archive, 0), format::ZIP_LOCAL_SIGNATURE);
        assert_eq!(
            read_u32(&archive, archive.len() - 22),
            format::ZIP_EOCD_SIGNATURE
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stops_immediately_on_cancellation_and_missing_file_without_eocd() {
        let root = temp_dir("kettu-zip-stream-cancel");
        let big = root.join("big.bin");
        fs::write(&big, vec![0x42u8; 3 * CHUNK_BYTES]).unwrap();

        let cancelled = AtomicBool::new(false);
        let mut state = ZipStreamState::new(
            vec![ResolvedEntry {
                archive_path: "big.bin".to_string(),
                fs_path: Some(big.to_string_lossy().into_owned()),
                mtime_ms: 1_700_000_000_000.0,
                size: (3 * CHUNK_BYTES) as u64,
            }],
            ZIP64_SIZE_LIMIT,
        );

        let first = state.next_chunk(&cancelled).unwrap().unwrap();
        assert!(!first.is_empty());

        cancelled.store(true, Ordering::Release);
        let err = state.next_chunk(&cancelled).unwrap_err();
        assert!(matches!(err, ZipStreamError::Cancelled));
        // File handle is already closed after cancellation so removal succeeds even on Windows.
        fs::remove_file(&big).unwrap();

        let missing = root.join("missing.bin");
        let not_cancelled = AtomicBool::new(false);
        let mut missing_state = ZipStreamState::new(
            vec![ResolvedEntry {
                archive_path: "missing.bin".to_string(),
                fs_path: Some(missing.to_string_lossy().into_owned()),
                mtime_ms: 1_700_000_000_000.0,
                size: 0,
            }],
            ZIP64_SIZE_LIMIT,
        );
        let missing_err = missing_state.next_chunk(&not_cancelled).unwrap_err();
        match missing_err {
            ZipStreamError::Archive {
                code,
                archive_path,
                message,
            } => {
                assert_eq!(code, "ENOENT");
                assert_eq!(archive_path, "missing.bin");
                assert!(!message.contains(&root.to_string_lossy().into_owned()));
            }
            other => panic!("unexpected error: {other:?}"),
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn handles_zip64_entry_count_boundaries_without_buffering() {
        let cancelled = AtomicBool::new(false);
        let entries: Vec<ResolvedEntry> = (0..65_536)
            .map(|i| ResolvedEntry {
                archive_path: format!("d{i}/"),
                fs_path: None,
                mtime_ms: 1_700_000_000_000.0,
                size: 0,
            })
            .collect();
        let mut state = ZipStreamState::new(entries, ZIP64_SIZE_LIMIT);
        let mut archive = Vec::new();
        while let Some(chunk) = state.next_chunk(&cancelled).unwrap() {
            archive.extend_from_slice(&chunk);
        }
        let eocd_off = archive.len() - 22;
        let loc_off = eocd_off - 20;
        let z64_off = loc_off - 56;
        assert_eq!(read_u32(&archive, eocd_off), format::ZIP_EOCD_SIGNATURE);
        assert_eq!(
            read_u32(&archive, loc_off),
            format::ZIP64_EOCD_LOCATOR_SIGNATURE
        );
        assert_eq!(read_u32(&archive, z64_off), format::ZIP64_EOCD_SIGNATURE);
    }

    #[test]
    fn native_handles_are_send_and_sync() {
        fn assert_send<T: Send>() {}
        fn assert_sync<T: Sync>() {}
        assert_send::<NativeZipCollectCancel>();
        assert_sync::<NativeZipCollectCancel>();
        assert_send::<NativeZipCollectSession>();
        assert_send::<NativeZipStreamWriter>();
        assert_sync::<NativeZipStreamWriter>();
    }
}
