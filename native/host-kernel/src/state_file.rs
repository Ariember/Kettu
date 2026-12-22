//! Atomic read, write, and quarantine operations for host state files.
//!
//! Each operation executes on a libuv worker thread via N-API `AsyncTask` and
//! surfaces Node-compatible `errno` codes without leaking file contents or
//! secrets in error messages.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use napi::bindgen_prelude::{AsyncTask, Env, Error, JsValue, Result, Task};
use napi_derive::napi;

const RENAME_RETRIES: u32 = 5;
const RENAME_RETRY_BASE: Duration = Duration::from_millis(20);
const MAX_PREALLOC_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateFileError {
    code: &'static str,
    syscall: &'static str,
    detail: &'static str,
}

impl StateFileError {
    const fn new(code: &'static str, syscall: &'static str, detail: &'static str) -> Self {
        Self {
            code,
            syscall,
            detail,
        }
    }

    fn from_io(syscall: &'static str, err: &io::Error) -> Self {
        let code = os_error_code(err);
        Self {
            code,
            syscall,
            detail: code_description(code),
        }
    }

    fn format_message(&self) -> String {
        format!("{}: {}, {}", self.code, self.detail, self.syscall)
    }
}

fn to_napi_error(env: &Env, error: StateFileError) -> Error {
    let reason = error.format_message();
    let Ok(mut object) = env.create_error(Error::from_reason(reason.clone())) else {
        return Error::from_reason(reason);
    };
    if let Err(err) = object.set("code", error.code) {
        return err;
    }
    if let Err(err) = object.set("syscall", error.syscall) {
        return err;
    }
    Error::from(object.to_unknown())
}

fn code_description(code: &'static str) -> &'static str {
    match code {
        "ENOENT" => "no such file or directory",
        "EACCES" => "permission denied",
        "EPERM" => "operation not permitted",
        "EISDIR" => "illegal operation on a directory",
        "ENOTDIR" => "not a directory",
        "EEXIST" => "file already exists",
        "EBUSY" => "resource busy or locked",
        "ELOOP" => "too many symbolic links encountered",
        "ENOSPC" => "no space left on device",
        "EROFS" => "read-only file system",
        "EXDEV" => "cross-device link not permitted",
        "ENAMETOOLONG" => "name too long",
        "EMFILE" => "too many open files",
        "ENFILE" => "file table overflow",
        "ENOMEM" => "not enough memory",
        "EINVAL" => "invalid argument",
        "EAGAIN" => "resource temporarily unavailable",
        "ENOTEMPTY" => "directory not empty",
        "EFBIG" => "file too large",
        "EDQUOT" => "disk quota exceeded",
        "ENXIO" => "no such device or address",
        _ => "i/o error",
    }
}

fn common_error_code(err: &io::Error) -> &'static str {
    match err.kind() {
        io::ErrorKind::NotFound => "ENOENT",
        io::ErrorKind::PermissionDenied => "EACCES",
        io::ErrorKind::AlreadyExists => "EEXIST",
        io::ErrorKind::InvalidInput => "EINVAL",
        io::ErrorKind::OutOfMemory => "ENOMEM",
        io::ErrorKind::WouldBlock => "EAGAIN",
        io::ErrorKind::NotADirectory => "ENOTDIR",
        io::ErrorKind::IsADirectory => "EISDIR",
        io::ErrorKind::ResourceBusy => "EBUSY",
        _ => "EIO",
    }
}

#[cfg(windows)]
fn os_error_code(err: &io::Error) -> &'static str {
    match err.raw_os_error() {
        Some(2 | 3 | 15) => "ENOENT",
        Some(4) => "EMFILE",
        Some(5 | 1920) => "EACCES",
        Some(8 | 14) => "ENOMEM",
        Some(16 | 32 | 33 | 108 | 170) => "EBUSY",
        Some(17) => "EXDEV",
        Some(19) => "EROFS",
        Some(39 | 112) => "ENOSPC",
        Some(80 | 183) => "EEXIST",
        Some(87 | 123 | 161 | 4390) => "EINVAL",
        Some(145) => "ENOTEMPTY",
        Some(206) => "ENAMETOOLONG",
        Some(267) => "ENOTDIR",
        Some(1314) => "EPERM",
        Some(1921) => "ELOOP",
        _ => common_error_code(err),
    }
}

#[cfg(unix)]
fn os_error_code(err: &io::Error) -> &'static str {
    match err.raw_os_error() {
        Some(libc::ENOENT) => "ENOENT",
        Some(libc::EACCES) => "EACCES",
        Some(libc::EPERM) => "EPERM",
        Some(libc::EISDIR) => "EISDIR",
        Some(libc::ENOTDIR) => "ENOTDIR",
        Some(libc::EEXIST) => "EEXIST",
        Some(libc::EBUSY) => "EBUSY",
        Some(libc::ELOOP) => "ELOOP",
        Some(libc::ENOSPC) => "ENOSPC",
        Some(libc::EROFS) => "EROFS",
        Some(libc::EXDEV) => "EXDEV",
        Some(libc::ENAMETOOLONG) => "ENAMETOOLONG",
        Some(libc::EMFILE) => "EMFILE",
        Some(libc::ENFILE) => "ENFILE",
        Some(libc::ENOMEM) => "ENOMEM",
        Some(libc::EINVAL) => "EINVAL",
        Some(libc::EAGAIN) => "EAGAIN",
        Some(libc::ENOTEMPTY) => "ENOTEMPTY",
        Some(libc::EFBIG) => "EFBIG",
        Some(libc::EDQUOT) => "EDQUOT",
        Some(libc::ENXIO) => "ENXIO",
        Some(libc::EIO) => "EIO",
        _ => common_error_code(err),
    }
}

#[cfg(not(any(unix, windows)))]
fn os_error_code(err: &io::Error) -> &'static str {
    common_error_code(err)
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn validate_target_path<'a>(
    path: &'a str,
    syscall: &'static str,
) -> std::result::Result<&'a Path, StateFileError> {
    if path.is_empty() || path.contains('\0') {
        return Err(StateFileError::new("EINVAL", syscall, "invalid argument"));
    }
    if path.ends_with('/') || (cfg!(windows) && path.ends_with('\\')) {
        return Err(StateFileError::new(
            "EISDIR",
            syscall,
            "illegal operation on a directory",
        ));
    }
    let target = Path::new(path);
    if target.file_name().is_none() {
        return Err(StateFileError::new("EINVAL", syscall, "invalid argument"));
    }
    Ok(target)
}

fn legacy_temp_path(path: &str) -> PathBuf {
    let mut tmp = OsString::with_capacity(path.len() + 4);
    tmp.push(path);
    tmp.push(".tmp");
    PathBuf::from(tmp)
}

fn clear_legacy_temp(tmp: &Path) -> std::result::Result<(), StateFileError> {
    // Older hosts left <file>.tmp behind on a failed write. Never truncate
    // it, even when it looks like a regular file (it could be a hard link).
    match fs::symlink_metadata(tmp) {
        Ok(meta) => {
            let code = if is_symlink_or_reparse(&meta) {
                Some("ELOOP")
            } else if meta.is_dir() {
                Some("EISDIR")
            } else if !meta.is_file() {
                Some("EINVAL")
            } else {
                None
            };
            if let Some(code) = code {
                return Err(StateFileError::new(code, "open", code_description(code)));
            }
            if let Err(err) = fs::remove_file(tmp)
                && err.kind() != io::ErrorKind::NotFound
            {
                return Err(StateFileError::from_io("unlink", &err));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(StateFileError::from_io("lstat", &err)),
    }
    Ok(())
}

fn open_temp_file(
    target: &Path,
    mode: Option<u32>,
) -> std::result::Result<(PathBuf, File), StateFileError> {
    // Independent writers must never rename or unlink each other's temporary
    // files. Keep them beside the destination so rename stays atomic.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let start = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = target.with_file_name(format!(
        ".kettu-{}-{start:x}-{id:x}.tmp",
        std::process::id()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode.unwrap_or(0o666) & 0o7777);
    }
    #[cfg(not(unix))]
    let _ = mode;
    options
        .open(&tmp)
        .map(|file| (tmp, file))
        .map_err(|err| StateFileError::from_io("open", &err))
}

fn rename_with_retries(from: &Path, to: &Path) -> std::result::Result<(), StateFileError> {
    rename_with_retries_using(from, to, |src, dst| fs::rename(src, dst), RENAME_RETRY_BASE)
}

fn rename_with_retries_using<F>(
    from: &Path,
    to: &Path,
    mut rename_fn: F,
    base_delay: Duration,
) -> std::result::Result<(), StateFileError>
where
    F: FnMut(&Path, &Path) -> io::Result<()>,
{
    for attempt in 0..=RENAME_RETRIES {
        match rename_fn(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                // Windows refuses the rename while a scanner or indexer briefly holds
                // the target open.
                let code = os_error_code(&err);
                let transient = matches!(code, "EPERM" | "EACCES" | "EBUSY");
                if !transient || attempt >= RENAME_RETRIES {
                    return Err(StateFileError::from_io("rename", &err));
                }
                // Windows reports EACCES when the destination is an existing directory;
                // fail fast as EISDIR instead of sleeping through transient retries.
                #[cfg(windows)]
                if fs::symlink_metadata(to).is_ok_and(|meta| meta.is_dir()) {
                    return Err(StateFileError::new(
                        "EISDIR",
                        "rename",
                        "illegal operation on a directory",
                    ));
                }
                let wait = base_delay.saturating_mul(attempt + 1);
                if !wait.is_zero() {
                    thread::sleep(wait);
                }
            }
        }
    }
    Err(StateFileError::new("EIO", "rename", "i/o error"))
}

fn read_state_file_sync(path: &str) -> std::result::Result<String, StateFileError> {
    if path.contains('\0') {
        return Err(StateFileError::new("EINVAL", "open", "invalid argument"));
    }
    if path.is_empty() {
        return Err(StateFileError::new(
            "ENOENT",
            "open",
            "no such file or directory",
        ));
    }
    let target = Path::new(path);
    let mut file = File::open(target).map_err(|err| {
        #[cfg(windows)]
        if err.raw_os_error() == Some(5) && fs::metadata(target).is_ok_and(|meta| meta.is_dir()) {
            return StateFileError::new("EISDIR", "read", "illegal operation on a directory");
        }
        StateFileError::from_io("open", &err)
    })?;

    let meta = file
        .metadata()
        .map_err(|err| StateFileError::from_io("fstat", &err))?;
    if meta.is_dir() {
        return Err(StateFileError::new(
            "EISDIR",
            "read",
            "illegal operation on a directory",
        ));
    }

    let initial_capacity = if meta.is_file() {
        usize::try_from(meta.len().min(MAX_PREALLOC_BYTES)).unwrap_or(0)
    } else {
        0
    };
    let mut bytes = Vec::with_capacity(initial_capacity);
    file.read_to_end(&mut bytes)
        .map_err(|err| StateFileError::from_io("read", &err))?;

    // Match Node's readFile(..., 'utf8') lossy decoding so corrupt binary files
    // surface as malformed JSON rather than OS read failures.
    Ok(match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    })
}

fn write_state_file_atomic_sync(
    path: &str,
    data: &str,
    mode: Option<u32>,
) -> std::result::Result<(), StateFileError> {
    let target = validate_target_path(path, "open")?;
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| StateFileError::from_io("mkdir", &err))?;
    }
    if fs::symlink_metadata(target).is_ok_and(|meta| meta.is_dir()) {
        return Err(StateFileError::new(
            "EISDIR",
            "open",
            "illegal operation on a directory",
        ));
    }

    clear_legacy_temp(&legacy_temp_path(path))?;
    let (tmp_path, mut file) = open_temp_file(target, mode)?;
    let written = file
        .write_all(data.as_bytes())
        .map_err(|err| StateFileError::from_io("write", &err))
        .and_then(|()| {
            file.sync_all()
                .map_err(|err| StateFileError::from_io("fsync", &err))
        });
    drop(file);
    let result = written.and_then(|()| rename_with_retries(&tmp_path, target));
    if result.is_err() {
        // Preserve the original write/rename error if cleanup also fails.
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

fn split_node_stem_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        // Match Node's path.extname: a leading dot alone (e.g. ".env") has no extension.
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    }
}

fn quarantine_target_path(path: &str, now_ms: i64) -> std::result::Result<PathBuf, StateFileError> {
    let source = validate_target_path(path, "rename")?;
    let Some(file_name) = source.file_name().and_then(|name| name.to_str()) else {
        return Err(StateFileError::new("EINVAL", "rename", "invalid argument"));
    };
    let (stem, ext) = split_node_stem_ext(file_name);
    let target_name = format!("{stem}.corrupt-{now_ms}{ext}");
    let target = match source.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(&target_name),
        _ => PathBuf::from(&target_name),
    };
    Ok(target)
}

fn quarantine_state_file_sync(
    path: &str,
    now: Option<i64>,
) -> std::result::Result<String, StateFileError> {
    let timestamp = now.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|duration| i64::try_from(duration.as_millis()).ok())
            .unwrap_or(0)
    });
    let target = quarantine_target_path(path, timestamp)?;
    if let Ok(meta) = fs::symlink_metadata(&target)
        && is_symlink_or_reparse(&meta)
    {
        return Err(StateFileError::new(
            "ELOOP",
            "rename",
            "too many symbolic links encountered",
        ));
    }
    rename_with_retries(Path::new(path), &target)?;
    target
        .into_os_string()
        .into_string()
        .map_err(|_| StateFileError::new("EINVAL", "rename", "invalid argument"))
}

pub struct ReadStateFileTask {
    path: String,
}

#[napi]
pub fn read_state_file(path: String) -> AsyncTask<ReadStateFileTask> {
    AsyncTask::new(ReadStateFileTask { path })
}

impl Task for ReadStateFileTask {
    type Output = std::result::Result<String, StateFileError>;
    type JsValue = String;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(read_state_file_sync(&self.path))
    }

    fn resolve(&mut self, env: Env, output: Self::Output) -> Result<Self::JsValue> {
        output.map_err(|err| to_napi_error(&env, err))
    }
}

pub struct WriteStateFileAtomicTask {
    path: String,
    data: String,
    mode: Option<u32>,
}

#[napi]
pub fn write_state_file_atomic(
    path: String,
    data: String,
    mode: Option<u32>,
) -> AsyncTask<WriteStateFileAtomicTask> {
    AsyncTask::new(WriteStateFileAtomicTask { path, data, mode })
}

impl Task for WriteStateFileAtomicTask {
    type Output = std::result::Result<(), StateFileError>;
    type JsValue = ();

    fn compute(&mut self) -> Result<Self::Output> {
        let data = std::mem::take(&mut self.data);
        Ok(write_state_file_atomic_sync(&self.path, &data, self.mode))
    }

    fn resolve(&mut self, env: Env, output: Self::Output) -> Result<Self::JsValue> {
        output.map_err(|err| to_napi_error(&env, err))
    }
}

pub struct QuarantineStateFileTask {
    path: String,
    now: Option<i64>,
}

#[napi]
pub fn quarantine_state_file(path: String, now: Option<i64>) -> AsyncTask<QuarantineStateFileTask> {
    AsyncTask::new(QuarantineStateFileTask { path, now })
}

impl Task for QuarantineStateFileTask {
    type Output = std::result::Result<String, StateFileError>;
    type JsValue = String;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(quarantine_state_file_sync(&self.path, self.now))
    }

    fn resolve(&mut self, env: Env, output: Self::Output) -> Result<Self::JsValue> {
        output.map_err(|err| to_napi_error(&env, err))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "kettu-state-file-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn join(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn read_write_roundtrip_and_path_error_semantics() {
        let dir = TempDir::new("roundtrip");
        let file = dir.join("nested").join("settings.json");
        let file_str = file.to_str().unwrap();

        let missing = read_state_file_sync(file_str).unwrap_err();
        assert_eq!(missing.code, "ENOENT");

        let payload = "{\n  \"user\": \"张三\",\n  \"big\": 9007199254740993\n}\n";
        write_state_file_atomic_sync(file_str, payload, Some(0o600)).unwrap();
        assert_eq!(read_state_file_sync(file_str).unwrap(), payload);
        assert!(!legacy_temp_path(file_str).exists());

        let dir_target = dir.join("as-dir");
        fs::create_dir(&dir_target).unwrap();
        let dir_str = dir_target.to_str().unwrap();
        assert_eq!(read_state_file_sync(dir_str).unwrap_err().code, "EISDIR");
        assert_eq!(
            write_state_file_atomic_sync(dir_str, "{}\n", None)
                .unwrap_err()
                .code,
            "EISDIR"
        );
        assert!(!legacy_temp_path(dir_str).exists());

        assert_eq!(
            read_state_file_sync("bad\0path.json").unwrap_err().code,
            "EINVAL"
        );
        assert_eq!(
            write_state_file_atomic_sync("", "{}\n", None)
                .unwrap_err()
                .code,
            "EINVAL"
        );
    }

    #[test]
    fn concurrent_writes_publish_a_single_complete_payload() {
        let dir = TempDir::new("concurrent");
        let file = dir.join("settings.json");
        let path = file.to_str().unwrap();
        let payloads = ["one", "two", "three", "four"].map(|key| key.repeat(32_768));
        let ready = std::sync::Barrier::new(payloads.len());
        thread::scope(|scope| {
            for data in &payloads {
                scope.spawn(|| {
                    ready.wait();
                    write_state_file_atomic_sync(path, data, Some(0o600)).unwrap();
                });
            }
        });
        assert!(payloads.contains(&read_state_file_sync(path).unwrap()));
        assert_eq!(fs::read_dir(&dir.path).unwrap().count(), 1);
    }

    #[test]
    fn write_atomic_never_truncates_a_hard_link() {
        let dir = TempDir::new("hard-link");
        let file = dir.join("state.json");
        let victim = dir.join("victim");
        fs::write(&victim, "original").unwrap();
        fs::hard_link(&victim, legacy_temp_path(file.to_str().unwrap())).unwrap();
        write_state_file_atomic_sync(file.to_str().unwrap(), "next", Some(0o600)).unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "original");
        assert_eq!(fs::read_to_string(&file).unwrap(), "next");
    }

    #[test]
    fn write_atomic_preserves_existing_file_when_tmp_is_blocked() {
        let dir = TempDir::new("blocked-tmp");
        let file = dir.join("state.json");
        let file_str = file.to_str().unwrap();
        fs::write(&file, "{\"v\":1}\n").unwrap();

        let tmp_dir = legacy_temp_path(file_str);
        fs::create_dir(&tmp_dir).unwrap();

        let err = write_state_file_atomic_sync(file_str, "{\"v\":2}\n", None).unwrap_err();
        assert_eq!(err.code, "EISDIR");
        assert_eq!(fs::read_to_string(&file).unwrap(), "{\"v\":1}\n");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn write_atomic_refuses_leftover_tmp_symlink() {
        let dir = TempDir::new("tmp-symlink");
        let file = dir.join("secrets.json");
        let file_str = file.to_str().unwrap();
        let victim = dir.join("victim.txt");
        fs::write(&file, "{\"old\":true}\n").unwrap();
        fs::write(&victim, "original-victim").unwrap();

        let tmp = legacy_temp_path(file_str);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&victim, &tmp).unwrap();
        }
        #[cfg(windows)]
        {
            if let Err(err) = std::os::windows::fs::symlink_file(&victim, &tmp) {
                if err.raw_os_error() == Some(1314) || err.kind() == io::ErrorKind::PermissionDenied
                {
                    return;
                }
                panic!("unexpected symlink_file error: {err}");
            }
        }

        let err =
            write_state_file_atomic_sync(file_str, "{\"secret\":\"TOP_SECRET\"}\n", Some(0o600))
                .unwrap_err();
        assert_eq!(err.code, "ELOOP");
        assert!(!err.format_message().contains("TOP_SECRET"));
        assert_eq!(fs::read_to_string(&victim).unwrap(), "original-victim");
        assert_eq!(fs::read_to_string(&file).unwrap(), "{\"old\":true}\n");
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_tightens_stale_tmp_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new("stale-mode");
        let file = dir.join("ssh-secrets.json");
        let file_str = file.to_str().unwrap();
        let tmp = legacy_temp_path(file_str);

        fs::write(&tmp, "stale-content").unwrap();
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644)).unwrap();

        write_state_file_atomic_sync(file_str, "{\"ok\":true}\n", Some(0o600)).unwrap();
        let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(fs::read_to_string(&file).unwrap(), "{\"ok\":true}\n");
        assert!(!tmp.exists());
    }

    #[test]
    fn rename_retries_transient_errors_and_fails_fast_on_permanent_ones() {
        let from = Path::new("from.tmp");
        let to = Path::new("to.json");

        let mut attempts = 0u32;
        rename_with_retries_using(
            from,
            to,
            |_, _| {
                attempts += 1;
                if attempts <= 3 {
                    Err(io::Error::new(io::ErrorKind::ResourceBusy, "busy"))
                } else {
                    Ok(())
                }
            },
            Duration::ZERO,
        )
        .unwrap();
        assert_eq!(attempts, 4);

        let mut exhausted = 0u32;
        let err = rename_with_retries_using(
            from,
            to,
            |_, _| {
                exhausted += 1;
                Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"))
            },
            Duration::ZERO,
        )
        .unwrap_err();
        assert_eq!(exhausted, RENAME_RETRIES + 1);
        assert_eq!(err.code, "EACCES");

        let mut permanent = 0u32;
        let err = rename_with_retries_using(
            from,
            to,
            |_, _| {
                permanent += 1;
                Err(io::Error::new(io::ErrorKind::NotFound, "missing"))
            },
            Duration::ZERO,
        )
        .unwrap_err();
        assert_eq!(permanent, 1);
        assert_eq!(err.code, "ENOENT");
    }

    #[test]
    fn quarantine_matches_node_naming_and_moves_file() {
        assert_eq!(split_node_stem_ext("settings.json"), ("settings", ".json"));
        assert_eq!(split_node_stem_ext("noext"), ("noext", ""));
        assert_eq!(split_node_stem_ext(".hidden"), (".hidden", ""));
        assert_eq!(split_node_stem_ext(".hidden.json"), (".hidden", ".json"));
        assert_eq!(split_node_stem_ext("trailing."), ("trailing", "."));

        let dir = TempDir::new("quarantine");
        let file = dir.join("settings.json");
        let file_str = file.to_str().unwrap();
        fs::write(&file, "{broken").unwrap();

        let moved = quarantine_state_file_sync(file_str, Some(1_700_000_000_000)).unwrap();
        assert_eq!(
            PathBuf::from(&moved),
            dir.join("settings.corrupt-1700000000000.json")
        );
        assert!(!file.exists());
        assert_eq!(fs::read_to_string(&moved).unwrap(), "{broken");

        let missing = quarantine_state_file_sync(file_str, Some(1_700_000_000_001)).unwrap_err();
        assert_eq!(missing.code, "ENOENT");
    }

    #[test]
    fn read_decodes_invalid_utf8_lossily_and_errors_never_leak_secrets() {
        let dir = TempDir::new("lossy-utf8");
        let file = dir.join("corrupt.json");
        fs::write(&file, b"{\"k\":\"\xff\xfe\"}").unwrap();
        let text = read_state_file_sync(file.to_str().unwrap()).unwrap();
        assert!(text.contains('\u{FFFD}'));

        let err = StateFileError::from_io(
            "open",
            &io::Error::new(io::ErrorKind::PermissionDenied, "secret=TOP_SECRET_VALUE"),
        );
        let msg = err.format_message();
        assert_eq!(msg, "EACCES: permission denied, open");
        assert!(!msg.contains("TOP_SECRET_VALUE"));
    }

    #[test]
    fn tasks_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<ReadStateFileTask>();
        assert_send::<WriteStateFileAtomicTask>();
        assert_send::<QuarantineStateFileTask>();
    }
}
