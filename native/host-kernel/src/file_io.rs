//! Native host-kernel file I/O for `FilesService`: bounded reads, version and conflict
//! checks, atomic writes, hardlink in-place writes, macOS extended attributes, uploads,
//! atomic batch copy/move/rename with rollback, and deletions.
//!
//! All filesystem work executes on libuv worker threads via a single shared `FileTask<T>`
//! N-API `AsyncTask`, holding incoming `Buffer` references across `compute()` and dropping
//! them on the JS main thread in `resolve()` without copying on the JS thread or leaking
//! file contents in error messages.

mod mutate;
pub(crate) mod platform;
pub(crate) mod read;
pub(crate) mod write;

use std::fs;
use std::io;
use std::path::Path;

use napi::bindgen_prelude::{
    AsyncTask, Buffer, Env, Error, JsValue, Result, Task, ToNapiValue, TypeName,
};
use napi_derive::napi;

use crate::host_paths::{join_path, path_key, resolve_path, strip_windows_prefix, within_key};
use mutate::{
    commit_rename_sync, delete_entries_sync, execute_copy_sync, execute_move_sync,
    plan_move_locks_sync, prepare_rename_sync,
};
use platform::{EntryKind, code_description, is_gone_io, is_taken_io, os_error_code, stat_path};
use read::{
    file_stamp_sync, inspect_file_sync, locate_project_path_sync, read_bytes_sync,
    read_content_sync, read_project_file_sync, stat_project_path_sync,
};
use write::{
    create_entry_sync, save_bytes_sync, upload_bytes_sync, upload_path_sync, write_text_sync,
};

const MAX_SAFE_JS_INT_F64: f64 = 9_007_199_254_740_991.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlatformKind {
    Win32,
    Darwin,
    Linux,
}

impl PlatformKind {
    pub(crate) fn parse(value: &str) -> FileIoResult<Self> {
        match value {
            "win32" => Ok(Self::Win32),
            "darwin" => Ok(Self::Darwin),
            "linux" | "aix" | "android" | "cygwin" | "freebsd" | "haiku" | "netbsd" | "openbsd"
            | "sunos" => Ok(Self::Linux),
            _ => Err(FileIoError::internal("Unsupported file platform")),
        }
    }

    pub(crate) const fn is_windows(self) -> bool {
        matches!(self, Self::Win32)
    }
}

#[derive(Debug, Clone)]
pub enum FileIoError {
    Domain {
        kind: &'static str,
        subject: String,
        limit: Option<u64>,
        detail: Option<String>,
    },
    Os {
        code: &'static str,
        syscall: &'static str,
    },
    Internal(String),
}

impl FileIoError {
    pub(crate) fn domain(kind: &'static str, subject: impl Into<String>) -> Self {
        Self::Domain {
            kind,
            subject: subject.into(),
            limit: None,
            detail: None,
        }
    }

    pub(crate) fn domain_limit(kind: &'static str, subject: impl Into<String>, limit: u64) -> Self {
        Self::Domain {
            kind,
            subject: subject.into(),
            limit: Some(limit),
            detail: None,
        }
    }

    pub(crate) fn xattr(detail: String) -> Self {
        Self::Domain {
            kind: "xattr_error",
            subject: String::new(),
            limit: None,
            detail: Some(detail),
        }
    }

    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    pub(crate) fn from_os(syscall: &'static str, err: &io::Error) -> Self {
        Self::Os {
            code: os_error_code(err),
            syscall,
        }
    }

    pub(crate) fn from_fs(syscall: &'static str, err: &io::Error, subject: &str) -> Self {
        if is_gone_io(err) {
            Self::domain("not_exist", subject)
        } else {
            Self::from_os(syscall, err)
        }
    }

    pub(crate) fn is_not_found(&self) -> bool {
        matches!(
            self,
            Self::Domain {
                kind: "not_exist",
                ..
            }
        )
    }

    pub(crate) fn os_code(&self) -> Option<&'static str> {
        match self {
            Self::Os { code, .. } => Some(code),
            _ => None,
        }
    }

    pub(crate) fn format_message(&self) -> String {
        match self {
            Self::Domain {
                kind,
                detail: Some(detail),
                ..
            } => format!("FILE_IO_{kind}: {detail}"),
            Self::Domain { kind, .. } => format!("FILE_IO_{kind}"),
            Self::Os { code, syscall } => {
                format!("{code}: {}, {syscall}", code_description(code))
            }
            Self::Internal(message) => message.clone(),
        }
    }
}

pub type FileIoResult<T> = std::result::Result<T, FileIoError>;

pub(crate) fn to_napi_error(env: &Env, error: FileIoError) -> Error {
    let reason = error.format_message();
    let Ok(mut object) = env.create_error(Error::from_reason(reason.clone())) else {
        return Error::from_reason(reason);
    };
    match error {
        FileIoError::Domain {
            kind,
            subject,
            limit,
            detail,
        } => {
            if let Err(err) = object.set("__kettuFileIoKind", kind) {
                return err;
            }
            if let Err(err) = object.set("__kettuFileIoSubject", subject) {
                return err;
            }
            if let Some(limit) = limit
                && let Err(err) = object.set("__kettuFileIoLimit", limit as f64)
            {
                return err;
            }
            if let Some(detail) = detail
                && let Err(err) = object.set("__kettuFileIoDetail", detail)
            {
                return err;
            }
        }
        FileIoError::Os { code, syscall } => {
            if let Err(err) = object.set("code", code) {
                return err;
            }
            if let Err(err) = object.set("syscall", syscall) {
                return err;
            }
        }
        FileIoError::Internal(_) => {}
    }
    Error::from(object.to_unknown())
}

pub(crate) fn parse_limit(value: f64) -> FileIoResult<u64> {
    if !value.is_finite() || value < 0.0 || value > MAX_SAFE_JS_INT_F64 {
        return Err(FileIoError::internal("invalid byte limit"));
    }
    Ok(value.trunc() as u64)
}

fn is_html_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    let len = bytes.len();
    (len >= 5 && bytes[len - 5..].eq_ignore_ascii_case(b".html"))
        || (len >= 4 && bytes[len - 4..].eq_ignore_ascii_case(b".htm"))
}

pub(crate) fn file_read_limit(shown: &str, default_limit: u64, html_limit: u64) -> u64 {
    if is_html_path(shown) {
        html_limit
    } else {
        default_limit
    }
}

pub(crate) fn normalize_relative(value: &str, platform: PlatformKind) -> FileIoResult<String> {
    let windows = platform.is_windows();
    if value.contains('\0') {
        return Err(FileIoError::domain("path_nul", ""));
    }
    if crate::host_paths::is_absolute_for_platform(value, windows)
        || value.starts_with('/')
        || (windows && value.starts_with('\\'))
    {
        return Err(FileIoError::domain("path_not_relative", ""));
    }
    let mut segments = Vec::new();
    for segment in value.split(|c| c == '/' || (windows && c == '\\')) {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return Err(FileIoError::domain("path_dot_dot", ""));
        }
        if windows && (segment.contains(':') || segment.ends_with(['.', ' '])) {
            return Err(FileIoError::domain("path_not_relative", ""));
        }
        segments.push(segment);
    }
    if segments.is_empty() {
        return Err(FileIoError::domain("path_no_name", ""));
    }
    Ok(segments.join("/"))
}

pub(crate) fn git_segment(segment: &str, platform: PlatformKind) -> bool {
    if platform == PlatformKind::Linux {
        segment == ".git"
    } else {
        segment.eq_ignore_ascii_case(".git")
    }
}

fn reject_git_alias(
    top: &str,
    real: &str,
    relative: &str,
    platform: PlatformKind,
) -> FileIoResult<()> {
    // Check the part below the canonical project root, including symlink targets.
    if Path::new(real)
        .components()
        .skip(Path::new(top).components().count())
        .any(|part| {
            part.as_os_str()
                .to_str()
                .is_some_and(|name| git_segment(name, platform))
        })
    {
        return Err(FileIoError::domain("inside_git", relative));
    }
    Ok(())
}

pub(crate) fn editable_relative(value: &str, platform: PlatformKind) -> FileIoResult<String> {
    let relative = normalize_relative(value, platform)?;
    if relative.split('/').any(|seg| git_segment(seg, platform)) {
        return Err(FileIoError::domain("inside_git", &relative));
    }
    Ok(relative)
}

pub(crate) fn normalize_folder(value: &str, platform: PlatformKind) -> FileIoResult<String> {
    if value.is_empty() || value == "." {
        Ok(String::new())
    } else {
        normalize_relative(value, platform)
    }
}

pub(crate) fn name_of(relative: &str) -> &str {
    match relative.rfind('/') {
        Some(idx) => &relative[idx + 1..],
        None => relative,
    }
}

pub(crate) fn folder_of(relative: &str) -> &str {
    match relative.rfind('/') {
        Some(idx) => &relative[..idx],
        None => "",
    }
}

pub(crate) fn canonicalize_strip(value: &str, platform: PlatformKind) -> io::Result<String> {
    let real = fs::canonicalize(Path::new(value))?;
    let raw = real.to_string_lossy().into_owned();
    let cleaned = if platform.is_windows() {
        strip_windows_prefix(&raw)
    } else {
        raw
    };
    Ok(cleaned)
}

pub(crate) fn lock_key(real: &str, platform: PlatformKind) -> String {
    let key = path_key(real, platform.is_windows());
    if platform == PlatformKind::Darwin {
        key.to_lowercase()
    } else {
        key
    }
}

pub(crate) fn within_paths(outer: &str, inner: &str, platform: PlatformKind) -> bool {
    let is_windows = platform.is_windows();
    let outer_key = path_key(outer, is_windows);
    let inner_key = path_key(inner, is_windows);
    within_key(&outer_key, &inner_key, is_windows)
}

pub(crate) fn real_root(root: &str, platform: PlatformKind) -> FileIoResult<String> {
    canonicalize_strip(root, platform).map_err(|err| FileIoError::from_fs("realpath", &err, root))
}

pub(crate) fn resolve_inside(
    root: &str,
    relative: &str,
    platform: PlatformKind,
) -> FileIoResult<String> {
    resolve_confined(root, relative, platform, false)
}

fn resolve_confined(
    root: &str,
    relative: &str,
    platform: PlatformKind,
    editable: bool,
) -> FileIoResult<String> {
    let is_windows = platform.is_windows();
    let joined = resolve_path(root, relative, is_windows);
    let real = canonicalize_strip(&joined, platform)
        .map_err(|err| FileIoError::from_fs("realpath", &err, relative))?;
    let root_base = real_root(root, platform)?;
    let root_key = path_key(&root_base, is_windows);
    let real_key = path_key(&real, is_windows);
    if real_key == root_key || !within_key(&root_key, &real_key, is_windows) {
        return Err(FileIoError::domain("outside_project", relative));
    }
    if editable {
        reject_git_alias(&root_base, &real, relative, platform)?;
    }
    Ok(real)
}

pub(crate) fn real_folder(
    root: &str,
    relative: &str,
    platform: PlatformKind,
) -> FileIoResult<String> {
    let real = if relative.is_empty() {
        real_root(root, platform)?
    } else {
        resolve_confined(root, relative, platform, true)?
    };
    let info =
        stat_path(Path::new(&real)).map_err(|err| FileIoError::from_fs("stat", &err, relative))?;
    if info.kind != EntryKind::Directory {
        return Err(FileIoError::domain("not_folder", relative));
    }
    Ok(real)
}

pub(crate) fn real_entry(
    root: &str,
    relative: &str,
    platform: PlatformKind,
) -> FileIoResult<String> {
    let parent = real_folder(root, folder_of(relative), platform)?;
    Ok(join_path(&parent, name_of(relative), platform.is_windows()))
}

pub(crate) fn remove_empty_folders(dirs: &[String]) {
    for dir in dirs.iter().rev() {
        let _ = fs::remove_dir(Path::new(dir));
    }
}

pub(crate) fn make_folders_with_tracking(
    root: &str,
    relative: &str,
    platform: PlatformKind,
) -> FileIoResult<(String, Vec<String>)> {
    let top = real_root(root, platform)?;
    if relative.is_empty() {
        return Ok((top, Vec::new()));
    }
    let is_windows = platform.is_windows();
    let mut real = top.clone();
    let mut created: Vec<String> = Vec::new();
    let res = (|| -> FileIoResult<String> {
        for segment in relative.split('/') {
            let next = join_path(&real, segment, is_windows);
            let made = match fs::create_dir(Path::new(&next)) {
                Ok(()) => {
                    created.push(next.clone());
                    true
                }
                Err(err) if is_taken_io(&err) => false,
                Err(err) => return Err(FileIoError::from_os("mkdir", &err)),
            };
            // What was there may be a link: it must lead to a folder in the project.
            real = canonicalize_strip(&next, platform)
                .map_err(|err| FileIoError::from_fs("realpath", &err, relative))?;
            if made && let Some(last) = created.last_mut() {
                *last = real.clone();
            }
            if !within_paths(&top, &real, platform) {
                return Err(FileIoError::domain("outside_project", relative));
            }
            reject_git_alias(&top, &real, relative, platform)?;
            let info = stat_path(Path::new(&real))
                .map_err(|err| FileIoError::from_fs("stat", &err, relative))?;
            if info.kind != EntryKind::Directory {
                return Err(FileIoError::domain("not_folder", relative));
            }
        }
        Ok(real)
    })();
    match res {
        Ok(dir) => Ok((dir, created)),
        Err(err) => {
            remove_empty_folders(&created);
            Err(err)
        }
    }
}

fn resolve_folder_sync(
    root: &str,
    relative_path: &str,
    platform: PlatformKind,
    editable_non_empty: bool,
) -> FileIoResult<NativeResolvedFolder> {
    let relative = if editable_non_empty {
        editable_relative(relative_path, platform)?
    } else {
        let folder = normalize_folder(relative_path, platform)?;
        if folder.split('/').any(|seg| git_segment(seg, platform)) {
            return Err(FileIoError::domain("inside_git", &folder));
        }
        folder
    };
    let top = real_root(root, platform)?;
    let real = real_folder(root, &relative, platform)?;
    let lock = lock_key(&real, platform);
    Ok(NativeResolvedFolder {
        top,
        real,
        relative,
        lock_key: lock,
    })
}

// ---------------------------------------------------------------------------
// Shared AsyncTask & N-API objects
// ---------------------------------------------------------------------------

/// Shared worker-pool task for all `file_io_*` operations.
///
/// Incoming `Buffer` payloads stay stored on `self.data` (never moved into `work`) so
/// `compute()` only borrows `&[u8]` on the worker thread and `resolve()` drops the JS
/// buffer reference safely on the JS main thread.
type FileOperation<T> = Box<dyn FnOnce(&[u8]) -> FileIoResult<T> + Send>;

pub struct FileTask<T: Send + 'static> {
    data: Option<Buffer>,
    work: Option<FileOperation<T>>,
}

impl<T: Send + ToNapiValue + TypeName + 'static> FileTask<T> {
    fn run<F>(work: F) -> AsyncTask<Self>
    where
        F: FnOnce() -> FileIoResult<T> + Send + 'static,
    {
        AsyncTask::new(Self {
            data: None,
            work: Some(Box::new(move |_| work())),
        })
    }

    fn with_buffer<F>(data: Buffer, work: F) -> AsyncTask<Self>
    where
        F: FnOnce(&[u8]) -> FileIoResult<T> + Send + 'static,
    {
        AsyncTask::new(Self {
            data: Some(data),
            work: Some(Box::new(work)),
        })
    }
}

impl<T: Send + ToNapiValue + TypeName + 'static> Task for FileTask<T> {
    type Output = FileIoResult<T>;
    type JsValue = T;

    fn compute(&mut self) -> Result<Self::Output> {
        let Some(work) = self.work.take() else {
            return Ok(Err(FileIoError::internal("file_io task executed twice")));
        };
        let bytes: &[u8] = self.data.as_deref().unwrap_or(&[]);
        Ok(work(bytes))
    }

    fn resolve(&mut self, env: Env, output: Self::Output) -> Result<Self::JsValue> {
        self.data = None;
        output.map_err(|err| to_napi_error(&env, err))
    }
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeFileStat {
    pub size: f64,
    pub mtime_ms: f64,
    pub ctime_ms: f64,
    pub kind: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeInspectFileResult {
    pub relative: String,
    pub real: String,
    pub stat: NativeFileStat,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeReadContentResult {
    pub kind: String,
    pub path: String,
    pub size: f64,
    pub limit: Option<f64>,
    pub text: Option<String>,
    pub editable: Option<bool>,
    pub version: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeFileStamp {
    pub mtime: f64,
    pub size: f64,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeProjectPathStat {
    pub kind: String,
    pub path: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeLocatedPath {
    pub path: String,
    pub kind: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeResolvedFolder {
    pub top: String,
    pub real: String,
    pub relative: String,
    pub lock_key: String,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeWriteTextOptions {
    pub root: String,
    pub relative_path: String,
    pub platform: String,
    pub expected_lock_key: String,
    pub expected_version: Option<String>,
    pub limit: f64,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeWriteTextResult {
    pub status: String,
    pub version: Option<String>,
    pub size: Option<f64>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeSaveBytesOptions {
    pub root: String,
    pub relative_path: String,
    pub platform: String,
    pub replace: bool,
    pub expected_mtime: Option<f64>,
    pub expected_size: Option<f64>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeRenamePlan {
    pub source: String,
    pub target: String,
    pub file_id: Option<String>,
    pub real_lock_key: String,
    pub dest_lock_key: String,
    pub created_parents: Option<Vec<String>>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeMoveLockPlan {
    pub parent_lock_key: String,
    pub lock_keys: Vec<String>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeExecuteMoveOptions {
    pub root: String,
    pub relative_paths: Vec<String>,
    pub folder: String,
    pub platform: String,
    pub expected_parent_lock_key: String,
    pub lock_keys: Vec<String>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeMoveResult {
    pub status: String,
    pub moved: Vec<String>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeExecuteCopyOptions {
    pub root: String,
    pub relative_paths: Vec<String>,
    pub folder: String,
    pub platform: String,
    pub expected_parent_lock_key: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeCopyResult {
    pub status: String,
    pub copied: Vec<String>,
}

// ---------------------------------------------------------------------------
// Direct N-API exports
// ---------------------------------------------------------------------------

#[napi]
pub fn file_io_read_project_file(
    root: String,
    relative_path: String,
    platform: String,
    read_limit: f64,
    html_read_limit: f64,
) -> AsyncTask<FileTask<NativeReadContentResult>> {
    FileTask::run(move || {
        let read_limit = parse_limit(read_limit)?;
        let html_limit = parse_limit(html_read_limit)?;
        read_project_file_sync(
            &root,
            &relative_path,
            PlatformKind::parse(&platform)?,
            read_limit,
            html_limit,
        )
    })
}

#[napi]
pub fn file_io_inspect_file(
    root: String,
    relative_path: String,
    platform: String,
) -> AsyncTask<FileTask<NativeInspectFileResult>> {
    FileTask::run(move || inspect_file_sync(&root, &relative_path, PlatformKind::parse(&platform)?))
}

#[napi]
pub fn file_io_read_content(
    real: String,
    shown: String,
    limit: f64,
) -> AsyncTask<FileTask<NativeReadContentResult>> {
    FileTask::run(move || read_content_sync(&real, &shown, parse_limit(limit)?))
}

#[napi]
pub fn file_io_read_bytes(
    root: String,
    relative_path: String,
    platform: String,
    limit: f64,
) -> AsyncTask<FileTask<Buffer>> {
    FileTask::run(move || {
        read_bytes_sync(
            &root,
            &relative_path,
            PlatformKind::parse(&platform)?,
            parse_limit(limit)?,
        )
        .map(Buffer::from)
    })
}

#[napi]
pub fn file_io_file_stamp(
    root: String,
    relative_path: String,
    platform: String,
) -> AsyncTask<FileTask<Option<NativeFileStamp>>> {
    FileTask::run(move || file_stamp_sync(&root, &relative_path, PlatformKind::parse(&platform)?))
}

#[napi]
pub fn file_io_stat(
    root: String,
    relative_path: String,
    platform: String,
) -> AsyncTask<FileTask<Option<NativeProjectPathStat>>> {
    FileTask::run(move || {
        stat_project_path_sync(&root, &relative_path, PlatformKind::parse(&platform)?)
    })
}

#[napi]
pub fn file_io_locate(
    root: String,
    relative_path: String,
    platform: String,
) -> AsyncTask<FileTask<NativeLocatedPath>> {
    FileTask::run(move || {
        locate_project_path_sync(&root, &relative_path, PlatformKind::parse(&platform)?)
    })
}

#[napi]
pub fn file_io_resolve_inside(
    root: String,
    relative_path: String,
    platform: String,
) -> AsyncTask<FileTask<String>> {
    FileTask::run(move || {
        let plat = PlatformKind::parse(&platform)?;
        let rel = normalize_relative(&relative_path, plat)?;
        resolve_inside(&root, &rel, plat)
    })
}

#[napi]
pub fn file_io_resolve_folder(
    root: String,
    relative_path: String,
    platform: String,
    editable_non_empty: bool,
) -> AsyncTask<FileTask<NativeResolvedFolder>> {
    FileTask::run(move || {
        resolve_folder_sync(
            &root,
            &relative_path,
            PlatformKind::parse(&platform)?,
            editable_non_empty,
        )
    })
}

#[napi]
pub fn file_io_write_text(
    options: NativeWriteTextOptions,
    data: Buffer,
) -> AsyncTask<FileTask<NativeWriteTextResult>> {
    FileTask::with_buffer(data, move |bytes| {
        write_text_sync(
            &options.root,
            &options.relative_path,
            PlatformKind::parse(&options.platform)?,
            &options.expected_lock_key,
            options.expected_version.as_deref(),
            parse_limit(options.limit)?,
            bytes,
        )
    })
}

#[napi]
pub fn file_io_create(
    root: String,
    relative_path: String,
    kind: String,
    platform: String,
) -> AsyncTask<FileTask<()>> {
    FileTask::run(move || {
        create_entry_sync(
            &root,
            &relative_path,
            &kind,
            PlatformKind::parse(&platform)?,
        )
    })
}

#[napi]
pub fn file_io_save_bytes(
    options: NativeSaveBytesOptions,
    data: Buffer,
) -> AsyncTask<FileTask<NativeFileStamp>> {
    FileTask::with_buffer(data, move |bytes| {
        let expected = match (options.expected_mtime, options.expected_size) {
            (Some(mtime), Some(size)) => Some((mtime, size)),
            _ => None,
        };
        save_bytes_sync(
            &options.root,
            &options.relative_path,
            PlatformKind::parse(&options.platform)?,
            bytes,
            options.replace,
            expected,
        )
    })
}

#[napi]
pub fn file_io_upload_bytes(
    root: String,
    relative_path: String,
    data: Buffer,
    replace: bool,
    platform: String,
) -> AsyncTask<FileTask<()>> {
    FileTask::with_buffer(data, move |bytes| {
        upload_bytes_sync(
            &root,
            &relative_path,
            PlatformKind::parse(&platform)?,
            bytes,
            replace,
        )
    })
}

#[napi]
pub fn file_io_upload_path(
    root: String,
    relative_path: String,
    source_path: String,
    replace: bool,
    platform: String,
) -> AsyncTask<FileTask<()>> {
    FileTask::run(move || {
        upload_path_sync(
            &root,
            &relative_path,
            &source_path,
            replace,
            PlatformKind::parse(&platform)?,
        )
    })
}

#[napi]
pub fn file_io_prepare_rename(
    root: String,
    from: String,
    to: String,
    platform: String,
) -> AsyncTask<FileTask<Option<NativeRenamePlan>>> {
    FileTask::run(move || prepare_rename_sync(&root, &from, &to, PlatformKind::parse(&platform)?))
}

#[napi]
pub fn file_io_commit_rename(
    root: String,
    plan: NativeRenamePlan,
    platform: String,
) -> AsyncTask<FileTask<()>> {
    FileTask::run(move || commit_rename_sync(&root, &plan, PlatformKind::parse(&platform)?))
}

#[napi]
pub fn file_io_plan_move_locks(
    root: String,
    relative_paths: Vec<String>,
    folder: String,
    platform: String,
) -> AsyncTask<FileTask<NativeMoveLockPlan>> {
    FileTask::run(move || {
        plan_move_locks_sync(
            &root,
            &relative_paths,
            &folder,
            PlatformKind::parse(&platform)?,
        )
    })
}

#[napi]
pub fn file_io_execute_move(
    options: NativeExecuteMoveOptions,
) -> AsyncTask<FileTask<NativeMoveResult>> {
    FileTask::run(move || {
        execute_move_sync(
            &options.root,
            &options.relative_paths,
            &options.folder,
            PlatformKind::parse(&options.platform)?,
            &options.expected_parent_lock_key,
            &options.lock_keys,
        )
    })
}

#[napi]
pub fn file_io_execute_copy(
    options: NativeExecuteCopyOptions,
) -> AsyncTask<FileTask<NativeCopyResult>> {
    FileTask::run(move || {
        execute_copy_sync(
            &options.root,
            &options.relative_paths,
            &options.folder,
            PlatformKind::parse(&options.platform)?,
            &options.expected_parent_lock_key,
        )
    })
}

#[napi]
pub fn file_io_delete(
    root: String,
    relative_paths: Vec<String>,
    permanently: bool,
    platform: String,
) -> AsyncTask<FileTask<Vec<String>>> {
    FileTask::run(move || {
        delete_entries_sync(
            &root,
            &relative_paths,
            permanently,
            PlatformKind::parse(&platform)?,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempWorkspace {
        base: PathBuf,
        root: PathBuf,
        outside: PathBuf,
    }

    impl TempWorkspace {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let raw = std::env::temp_dir()
                .join(format!("kettu-file-io-{label}-{}-{id}", std::process::id()));
            fs::create_dir_all(&raw).unwrap();
            let base =
                PathBuf::from(canonicalize_strip(raw.to_str().unwrap(), host_platform()).unwrap());
            let root = base.join("project");
            let outside = base.join("outside");
            fs::create_dir_all(&root).unwrap();
            fs::create_dir_all(&outside).unwrap();
            Self {
                base,
                root,
                outside,
            }
        }

        fn root_str(&self) -> &str {
            self.root.to_str().unwrap()
        }
    }

    impl Drop for TempWorkspace {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    fn host_platform() -> PlatformKind {
        if cfg!(windows) {
            PlatformKind::Win32
        } else if cfg!(target_os = "macos") {
            PlatformKind::Darwin
        } else {
            PlatformKind::Linux
        }
    }

    #[test]
    fn copy_name_preserves_extensions_dotfiles_and_clamps_long_stems() {
        assert_eq!(
            mutate::copy_name("a.ts", 1, false, PlatformKind::Linux).as_deref(),
            Some("a copy.ts")
        );
        assert_eq!(
            mutate::copy_name("a.test.ts", 2, false, PlatformKind::Linux).as_deref(),
            Some("a.test copy 2.ts")
        );
        assert_eq!(
            mutate::copy_name(".env", 1, false, PlatformKind::Linux).as_deref(),
            Some(".env copy")
        );
        assert_eq!(
            mutate::copy_name("v1.2", 1, true, PlatformKind::Linux).as_deref(),
            Some("v1.2 copy")
        );

        let len251 = format!("{}.txt", "a".repeat(247));
        assert_eq!(
            mutate::copy_name(&len251, 1, false, PlatformKind::Win32).as_deref(),
            Some(format!("{} copy.txt", "a".repeat(246)).as_str())
        );
        assert_eq!(
            mutate::copy_name(&len251, 2, false, PlatformKind::Win32).as_deref(),
            Some(format!("{} copy 2.txt", "a".repeat(244)).as_str())
        );

        // POSIX counts UTF-8 bytes without splitting multi-byte chars; win32 counts UTF-16 units.
        let cjk = format!("{}.txt", "\u{4f60}".repeat(83));
        assert_eq!(
            mutate::copy_name(&cjk, 1, false, PlatformKind::Linux).as_deref(),
            Some(format!("{} copy.txt", "\u{4f60}".repeat(82)).as_str())
        );
        assert_eq!(
            mutate::copy_name(&cjk, 1, false, PlatformKind::Win32).as_deref(),
            Some(format!("{} copy.txt", "\u{4f60}".repeat(83)).as_str())
        );

        let giant_ext = format!("a.{}", "x".repeat(253));
        assert_eq!(
            mutate::copy_name(&giant_ext, 1, false, PlatformKind::Win32),
            None
        );
        assert_eq!(
            mutate::copy_name(&giant_ext, 1, false, PlatformKind::Linux),
            None
        );
    }

    #[test]
    fn long_filename_atomic_write_and_parent_rollback_work_cleanly() {
        let ws = TempWorkspace::new("long-and-rollback");
        let plat = host_platform();

        // Atomic write on 250-char filename succeeds using fixed-length sibling temp file.
        let long_name = format!("{}.txt", "f".repeat(246));
        fs::write(ws.root.join(&long_name), "OLD").unwrap();
        let real = resolve_inside(ws.root_str(), &long_name, plat).unwrap();
        let key = lock_key(&real, plat);
        let written =
            write_text_sync(ws.root_str(), &long_name, plat, &key, None, 1024, b"NEW").unwrap();
        assert_eq!(written.status, "written");
        assert_eq!(fs::read_to_string(ws.root.join(&long_name)).unwrap(), "NEW");

        // Windows case-insensitive self-containment check rejects Folder/new/deep without creating dirs.
        assert!(mutate::is_directory_rename_into_itself(
            "folder",
            "Folder/new/deep",
            PlatformKind::Win32
        ));
        assert!(!mutate::is_directory_rename_into_itself(
            "folder",
            "Folder",
            PlatformKind::Win32
        ));
        assert!(!mutate::is_directory_rename_into_itself(
            "folder",
            "Folder/new/deep",
            PlatformKind::Linux
        ));

        // Rollback removes newly created empty parent directories when commit_rename fails.
        fs::create_dir_all(ws.root.join("src-dir")).unwrap();
        fs::write(ws.root.join("src-dir/keep.txt"), "keep").unwrap();
        let plan = prepare_rename_sync(ws.root_str(), "src-dir", "fresh/nested/moved", plat)
            .unwrap()
            .unwrap();
        assert!(ws.root.join("fresh/nested").exists());
        // Create collision at destination before commit so commit_rename_sync fails and rolls back.
        fs::write(ws.root.join("fresh/nested/moved"), "occupied").unwrap();
        let err = commit_rename_sync(ws.root_str(), &plan, plat);
        assert!(matches!(
            err,
            Err(FileIoError::Domain {
                kind: "already_exists",
                ..
            })
        ));
        // Occupied dir cannot be removed, so remove the blocker and verify clean rollback on fresh target.
        fs::remove_dir_all(ws.root.join("fresh")).unwrap();
        let plan2 = prepare_rename_sync(ws.root_str(), "src-dir", "fresh2/nested/moved", plat)
            .unwrap()
            .unwrap();
        // Mutate source identity so commit fails while fresh2/nested is empty -> both roll back.
        fs::rename(ws.root.join("src-dir"), ws.root.join("src-dir-gone")).unwrap();
        let _ = commit_rename_sync(ws.root_str(), &plan2, plat);
        assert!(!ws.root.join("fresh2").exists());
    }

    #[test]
    fn bounded_read_handles_utf8_invalid_utf8_binary_and_oversize_versions() {
        let ws = TempWorkspace::new("read");
        let plat = host_platform();

        fs::write(ws.root.join("utf8.txt"), "hello 世界\n").unwrap();
        let text = read_project_file_sync(ws.root_str(), "utf8.txt", plat, 1024, 2048).unwrap();
        assert_eq!(text.kind, "text");
        assert_eq!(text.editable, Some(true));
        assert_eq!(text.text.as_deref(), Some("hello 世界\n"));
        assert_eq!(text.version.len(), 64);

        fs::write(ws.root.join("lossy.txt"), [0x61, 0xff, 0x62]).unwrap();
        let lossy = read_project_file_sync(ws.root_str(), "lossy.txt", plat, 1024, 2048).unwrap();
        assert_eq!(lossy.kind, "text");
        assert_eq!(lossy.editable, Some(false));
        assert!(lossy.text.as_deref().unwrap().contains('\u{FFFD}'));

        fs::write(ws.root.join("bin.dat"), [0x41, 0x00, 0x42]).unwrap();
        let bin = read_project_file_sync(ws.root_str(), "bin.dat", plat, 1024, 2048).unwrap();
        assert_eq!(bin.kind, "binary");
        assert_eq!(bin.version.len(), 64);

        fs::write(ws.root.join("big.txt"), vec![b'x'; 200]).unwrap();
        let big = read_project_file_sync(ws.root_str(), "big.txt", plat, 100, 200).unwrap();
        assert_eq!(big.kind, "too-large");
        assert_eq!(big.limit, Some(100.0));
        assert!(big.version.starts_with("stat:"));
        assert_eq!(big.version.len(), 5 + 64);

        fs::write(ws.root.join("page.HTML"), vec![b'h'; 200]).unwrap();
        let html = read_project_file_sync(ws.root_str(), "page.HTML", plat, 100, 200).unwrap();
        assert_eq!(html.kind, "text");
    }

    #[test]
    fn write_save_and_hardlink_preserve_version_conflicts_and_inode() {
        let ws = TempWorkspace::new("write");
        let plat = host_platform();

        create_entry_sync(ws.root_str(), "nested/doc.txt", "file", plat).unwrap();
        let real = resolve_inside(ws.root_str(), "nested/doc.txt", plat).unwrap();
        let key = lock_key(&real, plat);

        let first = write_text_sync(
            ws.root_str(),
            "nested/doc.txt",
            plat,
            &key,
            None,
            1024,
            b"v1",
        )
        .unwrap();
        assert_eq!(first.status, "written");
        let v1 = first.version.unwrap();

        let conflict = write_text_sync(
            ws.root_str(),
            "nested/doc.txt",
            plat,
            &key,
            Some("deadbeef"),
            1024,
            b"v2",
        );
        assert!(matches!(
            conflict,
            Err(FileIoError::Domain {
                kind: "changed_since_read",
                ..
            })
        ));

        // Hardlink write updates in place and keeps both links in sync.
        let link_path = ws.root.join("nested/doc-link.txt");
        fs::hard_link(ws.root.join("nested/doc.txt"), &link_path).unwrap();
        let second = write_text_sync(
            ws.root_str(),
            "nested/doc.txt",
            plat,
            &key,
            Some(&v1),
            1024,
            b"v2-updated",
        )
        .unwrap();
        assert_eq!(second.status, "written");
        assert_eq!(fs::read_to_string(&link_path).unwrap(), "v2-updated");

        // Save with expected stamp enforces conflict check.
        let stamp = file_stamp_sync(ws.root_str(), "nested/doc.txt", plat)
            .unwrap()
            .unwrap();
        let written = save_bytes_sync(
            ws.root_str(),
            "nested/doc.txt",
            plat,
            b"saved-bytes",
            true,
            Some((stamp.mtime, stamp.size)),
        )
        .unwrap();
        assert_eq!(
            fs::read(ws.root.join("nested/doc.txt")).unwrap(),
            b"saved-bytes"
        );
        let visible = file_stamp_sync(ws.root_str(), "nested/doc.txt", plat)
            .unwrap()
            .unwrap();
        assert_eq!(written.mtime, visible.mtime);
        assert_eq!(written.size, b"saved-bytes".len() as f64);
        assert_eq!(written.size, visible.size);
        let stale = save_bytes_sync(
            ws.root_str(),
            "nested/doc.txt",
            plat,
            b"stale",
            true,
            Some((stamp.mtime, stamp.size)),
        );
        assert!(matches!(
            stale,
            Err(FileIoError::Domain {
                kind: "changed_outside",
                ..
            })
        ));
    }

    #[test]
    fn rename_rechecks_the_source_identity_and_never_overwrites_a_new_destination() {
        let ws = TempWorkspace::new("rename-race");
        let platform = host_platform();
        let source = ws.root.join("source");
        let dest = ws.root.join("dest");
        fs::write(&source, "original").unwrap();
        let plan = prepare_rename_sync(ws.root_str(), "source", "dest", platform)
            .unwrap()
            .unwrap();
        fs::rename(&source, ws.root.join("old")).unwrap();
        fs::write(&source, "replacement").unwrap();
        assert!(matches!(
            commit_rename_sync(ws.root_str(), &plan, platform),
            Err(FileIoError::Domain {
                kind: "changed_since_read",
                ..
            })
        ));
        assert!(!dest.exists());
        fs::write(&dest, "another writer").unwrap();
        assert_eq!(
            platform::rename_new(&source, &dest).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read_to_string(&source).unwrap(), "replacement");
        assert_eq!(fs::read_to_string(&dest).unwrap(), "another writer");
    }

    #[test]
    fn batch_copy_move_and_rename_enforce_atomicity_and_no_overwrite() {
        let ws = TempWorkspace::new("mutate");
        let plat = host_platform();

        fs::create_dir_all(ws.root.join("left")).unwrap();
        fs::write(ws.root.join("left/a.txt"), "a").unwrap();
        fs::create_dir_all(ws.root.join("z/inside")).unwrap();
        fs::create_dir_all(ws.root.join("dest")).unwrap();

        let parent = resolve_folder_sync(ws.root_str(), "z/inside", plat, false).unwrap();
        let self_copy = execute_copy_sync(
            ws.root_str(),
            &["left".to_string(), "z".to_string()],
            "z/inside",
            plat,
            &parent.lock_key,
        );
        assert!(matches!(
            self_copy,
            Err(FileIoError::Domain {
                kind: "copy_into_itself",
                ..
            })
        ));
        assert!(!ws.root.join("z/inside/left").exists());

        let dest = resolve_folder_sync(ws.root_str(), "dest", plat, false).unwrap();
        let copied = execute_copy_sync(
            ws.root_str(),
            &["left/a.txt".to_string(), "left/a.txt".to_string()],
            "dest",
            plat,
            &dest.lock_key,
        )
        .unwrap();
        assert_eq!(copied.copied, vec!["dest/a.txt", "dest/a copy.txt"]);

        let plan = prepare_rename_sync(ws.root_str(), "dest/a.txt", "dest/renamed.txt", plat)
            .unwrap()
            .unwrap();
        commit_rename_sync(ws.root_str(), &plan, plat).unwrap();
        assert!(!ws.root.join("dest/a.txt").exists());
        assert_eq!(
            fs::read_to_string(ws.root.join("dest/renamed.txt")).unwrap(),
            "a"
        );
    }

    #[test]
    fn symlink_escape_and_upload_boundaries_are_rejected() {
        let ws = TempWorkspace::new("boundary");
        let plat = host_platform();
        let secret = ws.outside.join("secret.txt");
        fs::write(&secret, "top-secret").unwrap();

        let escape_link = ws.root.join("away");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&ws.outside, &escape_link).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&ws.outside, &escape_link).is_ok();
        #[cfg(not(any(unix, windows)))]
        let linked = false;

        if linked {
            let escaped = resolve_inside(ws.root_str(), "away/secret.txt", plat);
            assert!(matches!(
                escaped,
                Err(FileIoError::Domain {
                    kind: "outside_project",
                    ..
                })
            ));
            let created = create_entry_sync(ws.root_str(), "away/deeper/new.txt", "file", plat);
            assert!(matches!(
                created,
                Err(FileIoError::Domain {
                    kind: "outside_project",
                    ..
                })
            ));
            assert!(!ws.outside.join("deeper").exists());
        }

        upload_path_sync(
            ws.root_str(),
            "imported.txt",
            secret.to_str().unwrap(),
            false,
            plat,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(ws.root.join("imported.txt")).unwrap(),
            "top-secret"
        );
        let dup = upload_path_sync(
            ws.root_str(),
            "imported.txt",
            secret.to_str().unwrap(),
            false,
            plat,
        );
        assert!(matches!(
            dup,
            Err(FileIoError::Domain {
                kind: "already_exists",
                ..
            })
        ));
    }

    #[test]
    fn shared_file_task_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<FileTask<()>>();
        assert_send::<FileTask<String>>();
        assert_send::<FileTask<Buffer>>();
        assert_send::<FileTask<NativeReadContentResult>>();
        assert_send::<FileTask<NativeWriteTextResult>>();
    }
}
