//! Native desktop profile resolution and exclusive SQLite locking.
//!
//! Matches `native/desktop/preview/live-service.ts` (`appData`, `lockProfile`) and
//! `native/host-kernel/src/profile.rs` so Rust desktop hosts and Node sidecars share
//! identical profile isolation, reserved-directory guards, and lock semantics.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OpenFlags};

/// Error code returned when another live host or broker already holds the profile lock.
pub const ERR_PROFILE_BUSY: &str = "profile_busy";

/// Error code returned when profile resolution, validation, or lock setup fails.
pub const ERR_HOST_START_FAILED: &str = "host_start_failed";

/// Packaged or overridden desktop profile directory name (synced with `src/shared/storage.ts`).
pub const DESKTOP_PROFILE_DIR: &str = "Oinas";

/// Unpackaged default development profile directory name (synced with `src/shared/storage.ts`).
pub const DESKTOP_DEV_PROFILE_DIR: &str = "Oinas Dev";

/// Profile lock file inside the profile directory (synced with `live-service.ts`).
pub const PROFILE_LOCK_FILE: &str = "gpui-lock.sqlite";

const ENV_GPUI_DATA_DIR: &str = "KETTU_GPUI_DATA_DIR";
const ENV_USER_DATA: &str = "KETTU_USER_DATA";
const RESERVED_KETTU_DIR: &str = "Kettu";
const RESERVED_KETTU_DEV_DIR: &str = "Kettu Dev";
const BROKER_LOCK_OINAS: &str = "gpui-broker-lock-oinas.sqlite";
const BROKER_LOCK_OINAS_DEV: &str = "gpui-broker-lock-oinas-dev.sqlite";

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// Resolves and validates the desktop profile directory without creating it on disk.
///
/// An explicit `override_parent` takes precedence over `KETTU_GPUI_DATA_DIR`, which in turn
/// takes precedence over the platform app-data directory. Any explicit or environment override
/// always selects `Oinas`; otherwise `packaged` selects `Oinas` and dev builds select `Oinas Dev`.
pub fn resolve_profile(
    override_parent: Option<&Path>,
    packaged: bool,
) -> Result<PathBuf, &'static str> {
    let env_override = std::env::var_os(ENV_GPUI_DATA_DIR).map(PathBuf::from);
    let app_data = platform_app_data_dir()?;
    let reserved_user_data = read_reserved_user_data_env()?;
    resolve_profile_with(
        override_parent,
        env_override.as_deref(),
        &app_data,
        reserved_user_data.as_deref(),
        packaged,
    )
}

/// Exclusive SQLite lock on `<profile>/gpui-lock.sqlite`, compatible with the N-API lock in
/// `native/host-kernel/src/profile.rs`.
///
/// Released explicitly via [`ProfileLock::release`] or automatically on [`Drop`]. The lock
/// file itself is never unlinked so concurrent contenders always synchronize on the same inode.
pub struct ProfileLock {
    db: Option<Connection>,
    profile_dir: PathBuf,
    lock_path: PathBuf,
}

impl ProfileLock {
    /// Validates `profile`, creates it only when authorized, verifies it is either empty or
    /// already initialized with a regular `gpui-lock.sqlite`, and acquires `BEGIN EXCLUSIVE`
    /// with a zero busy timeout.
    pub fn acquire(profile: &Path) -> Result<Self, &'static str> {
        let app_data = platform_app_data_dir()?;
        let reserved_user_data = read_reserved_user_data_env()?;
        Self::acquire_with(profile, &app_data, reserved_user_data.as_deref())
    }

    fn acquire_with(
        profile: &Path,
        app_data: &Path,
        reserved_user_data: Option<&Path>,
    ) -> Result<Self, &'static str> {
        let target = validate_profile_target(profile, app_data, reserved_user_data)?;

        create_dir_all_private(&target.canonical_profile).map_err(|_| ERR_HOST_START_FAILED)?;

        let dir_meta =
            fs::symlink_metadata(&target.canonical_profile).map_err(|_| ERR_HOST_START_FAILED)?;
        if is_symlink_or_reparse(&dir_meta) || !dir_meta.is_dir() {
            return Err(ERR_HOST_START_FAILED);
        }

        let real_profile = canonical_existing_path(&target.canonical_profile)?;
        if !same_path_platform(&real_profile, &target.canonical_profile) {
            return Err(ERR_HOST_START_FAILED);
        }
        check_not_reserved(&real_profile, &target.reserved_roots)?;

        validate_profile_dir_contents(&real_profile)?;

        let lock_path = real_profile.join(PROFILE_LOCK_FILE);
        let db = open_exclusive_sqlite_lock(&lock_path)?;
        Ok(Self {
            db: Some(db),
            profile_dir: real_profile,
            lock_path,
        })
    }

    /// Returns the canonical profile directory protected by this lock.
    pub fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }

    /// Returns the path to `gpui-lock.sqlite` held by this lock.
    pub fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    /// Explicitly releases the SQLite exclusive lock and closes the connection.
    pub fn release(mut self) -> Result<(), &'static str> {
        release_connection(self.db.take())
    }
}

impl Drop for ProfileLock {
    fn drop(&mut self) {
        let _ = release_connection(self.db.take());
    }
}

impl fmt::Debug for ProfileLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProfileLock")
            .field("locked", &self.db.is_some())
            .finish()
    }
}

/// Lifetime exclusive SQLite lock stored OUTSIDE the profile directory in its resolved parent
/// and qualified by profile name (`Oinas` vs `Oinas Dev`).
///
/// Held for the entire desktop lifetime, including across transfer to a Node sidecar while
/// [`ProfileLock`] is temporarily released before spawning the sidecar and reacquired only
/// after the sidecar exits.
pub struct BrokerLock {
    db: Option<Connection>,
    lock_path: PathBuf,
}

impl BrokerLock {
    /// Validates `profile` and acquires the sibling broker lock in the resolved parent directory
    /// without creating the profile directory itself.
    pub fn acquire(profile: &Path) -> Result<Self, &'static str> {
        let app_data = platform_app_data_dir()?;
        let reserved_user_data = read_reserved_user_data_env()?;
        Self::acquire_with(profile, &app_data, reserved_user_data.as_deref())
    }

    fn acquire_with(
        profile: &Path,
        app_data: &Path,
        reserved_user_data: Option<&Path>,
    ) -> Result<Self, &'static str> {
        let target = validate_profile_target(profile, app_data, reserved_user_data)?;

        // If the profile directory already exists, reject unrelated or tampered directories
        // before creating or opening any lock file in the parent.
        match fs::symlink_metadata(&target.canonical_profile) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    return Err(ERR_HOST_START_FAILED);
                }
                validate_profile_dir_contents(&target.canonical_profile)?;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(ERR_HOST_START_FAILED),
        }

        create_dir_all_private(&target.canonical_parent).map_err(|_| ERR_HOST_START_FAILED)?;

        let parent_meta =
            fs::symlink_metadata(&target.canonical_parent).map_err(|_| ERR_HOST_START_FAILED)?;
        if is_symlink_or_reparse(&parent_meta) || !parent_meta.is_dir() {
            return Err(ERR_HOST_START_FAILED);
        }

        let real_parent = canonical_existing_path(&target.canonical_parent)?;
        if !same_path_platform(&real_parent, &target.canonical_parent) {
            return Err(ERR_HOST_START_FAILED);
        }

        let lock_path = real_parent.join(broker_lock_file_name(target.profile_name)?);
        check_not_reserved(&lock_path, &target.reserved_roots)?;

        let db = open_exclusive_sqlite_lock(&lock_path)?;
        Ok(Self {
            db: Some(db),
            lock_path,
        })
    }

    /// Returns the path to the sibling broker lock file in the resolved parent.
    pub fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    /// Explicitly releases the broker SQLite exclusive lock and closes the connection.
    pub fn release(mut self) -> Result<(), &'static str> {
        release_connection(self.db.take())
    }
}

impl Drop for BrokerLock {
    fn drop(&mut self) {
        let _ = release_connection(self.db.take());
    }
}

impl fmt::Debug for BrokerLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrokerLock")
            .field("locked", &self.db.is_some())
            .finish()
    }
}

struct ValidatedProfileTarget {
    canonical_parent: PathBuf,
    canonical_profile: PathBuf,
    profile_name: &'static str,
    reserved_roots: Vec<PathBuf>,
}

fn resolve_profile_with(
    override_parent: Option<&Path>,
    env_override: Option<&Path>,
    app_data: &Path,
    reserved_user_data: Option<&Path>,
    packaged: bool,
) -> Result<PathBuf, &'static str> {
    let has_override = override_parent.is_some() || env_override.is_some();
    let raw_parent = override_parent.or(env_override).unwrap_or(app_data);
    let normalized_parent = normalize_absolute_platform(raw_parent)?;
    let canonical_parent = canonical_existing_ancestors(&normalized_parent)?;
    ensure_existing_is_dir(&canonical_parent)?;

    let name = if packaged || has_override {
        DESKTOP_PROFILE_DIR
    } else {
        DESKTOP_DEV_PROFILE_DIR
    };
    let profile_dir = canonical_parent.join(name);

    let reserved_roots = collect_reserved_roots(app_data, reserved_user_data)?;
    check_not_reserved(&profile_dir, &reserved_roots)?;
    reject_symlink_or_non_dir_if_exists(&profile_dir)?;

    Ok(profile_dir)
}

fn validate_profile_target(
    profile: &Path,
    app_data: &Path,
    reserved_user_data: Option<&Path>,
) -> Result<ValidatedProfileTarget, &'static str> {
    if contains_nul(profile) || has_parent_dir_component(profile) {
        return Err(ERR_HOST_START_FAILED);
    }
    let normalized_profile = normalize_absolute_platform(profile)?;
    let raw_name = normalized_profile
        .file_name()
        .ok_or(ERR_HOST_START_FAILED)?;
    let profile_name = authorized_profile_name(raw_name)?;
    let raw_parent = normalized_profile.parent().ok_or(ERR_HOST_START_FAILED)?;
    if raw_parent == normalized_profile {
        return Err(ERR_HOST_START_FAILED);
    }

    let canonical_parent = canonical_existing_ancestors(raw_parent)?;
    ensure_existing_is_dir(&canonical_parent)?;
    let canonical_profile = canonical_parent.join(profile_name);

    let reserved_roots = collect_reserved_roots(app_data, reserved_user_data)?;
    check_not_reserved(&normalized_profile, &reserved_roots)?;
    check_not_reserved(&canonical_profile, &reserved_roots)?;
    reject_symlink_or_non_dir_if_exists(&canonical_profile)?;

    Ok(ValidatedProfileTarget {
        canonical_parent,
        canonical_profile,
        profile_name,
        reserved_roots,
    })
}

fn authorized_profile_name(name: &OsStr) -> Result<&'static str, &'static str> {
    if name == OsStr::new(DESKTOP_PROFILE_DIR) {
        Ok(DESKTOP_PROFILE_DIR)
    } else if name == OsStr::new(DESKTOP_DEV_PROFILE_DIR) {
        Ok(DESKTOP_DEV_PROFILE_DIR)
    } else {
        Err(ERR_HOST_START_FAILED)
    }
}

fn broker_lock_file_name(profile_name: &str) -> Result<&'static str, &'static str> {
    match profile_name {
        DESKTOP_PROFILE_DIR => Ok(BROKER_LOCK_OINAS),
        DESKTOP_DEV_PROFILE_DIR => Ok(BROKER_LOCK_OINAS_DEV),
        _ => Err(ERR_HOST_START_FAILED),
    }
}

fn platform_app_data_dir() -> Result<PathBuf, &'static str> {
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(dir));
        }
        if let Some(home) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(home).join("AppData").join("Roaming"));
        }
        if let (Some(drive), Some(path)) = (
            std::env::var_os("HOMEDRIVE").filter(|v| !v.is_empty()),
            std::env::var_os("HOMEPATH").filter(|v| !v.is_empty()),
        ) {
            let mut home = OsString::with_capacity(drive.len() + path.len());
            home.push(drive);
            home.push(path);
            return Ok(PathBuf::from(home).join("AppData").join("Roaming"));
        }
        Err(ERR_HOST_START_FAILED)
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
            })
            .ok_or(ERR_HOST_START_FAILED)
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(dir));
        }
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| PathBuf::from(home).join(".config"))
            .ok_or(ERR_HOST_START_FAILED)
    }
}

fn read_reserved_user_data_env() -> Result<Option<PathBuf>, &'static str> {
    let Some(raw) = std::env::var_os(ENV_USER_DATA) else {
        return Ok(None);
    };
    trim_optional_env_path(&raw)
}

fn trim_optional_env_path(raw: &OsStr) -> Result<Option<PathBuf>, &'static str> {
    if raw.is_empty() {
        return Ok(None);
    }
    if let Some(text) = raw.to_str() {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        return Ok(Some(PathBuf::from(trimmed)));
    }
    Ok(Some(PathBuf::from(raw)))
}

fn collect_reserved_roots(
    app_data: &Path,
    reserved_user_data: Option<&Path>,
) -> Result<Vec<PathBuf>, &'static str> {
    let normalized_app_data = normalize_absolute_platform(app_data)?;
    let mut raw_reserved = vec![
        normalized_app_data.join(RESERVED_KETTU_DIR),
        normalized_app_data.join(RESERVED_KETTU_DEV_DIR),
    ];

    if let Some(user_data) = reserved_user_data {
        if let Some(trimmed) = trim_optional_env_path(user_data.as_os_str())? {
            let resolved = resolve_reserved_input(&trimmed)?;
            raw_reserved.push(resolved);
        }
    }

    let mut roots = Vec::with_capacity(raw_reserved.len() * 2);
    for reserved in raw_reserved {
        let canonical = canonical_existing_ancestors(&reserved)?;
        roots.push(reserved);
        roots.push(canonical);
    }
    Ok(roots)
}

fn resolve_reserved_input(path: &Path) -> Result<PathBuf, &'static str> {
    if contains_nul(path) {
        return Err(ERR_HOST_START_FAILED);
    }
    if let Ok(abs) = normalize_absolute_platform(path) {
        return Ok(abs);
    }
    let cwd = std::env::current_dir().map_err(|_| ERR_HOST_START_FAILED)?;
    normalize_absolute_platform(&cwd.join(path))
}

fn check_not_reserved(candidate: &Path, reserved_roots: &[PathBuf]) -> Result<(), &'static str> {
    for root in reserved_roots {
        if same_or_inside_platform(candidate, root) {
            return Err(ERR_HOST_START_FAILED);
        }
    }
    Ok(())
}

fn ensure_existing_is_dir(path: &Path) -> Result<(), &'static str> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(ERR_HOST_START_FAILED),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ERR_HOST_START_FAILED),
    }
}

fn reject_symlink_or_non_dir_if_exists(path: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                Err(ERR_HOST_START_FAILED)
            } else {
                Ok(())
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ERR_HOST_START_FAILED),
    }
}

fn validate_profile_dir_contents(dir: &Path) -> Result<(), &'static str> {
    let entries = fs::read_dir(dir).map_err(|_| ERR_HOST_START_FAILED)?;
    let mut non_empty = false;
    let mut saw_lock_name = false;
    for entry in entries {
        let entry = entry.map_err(|_| ERR_HOST_START_FAILED)?;
        non_empty = true;
        if entry.file_name() == OsStr::new(PROFILE_LOCK_FILE) {
            saw_lock_name = true;
        }
    }
    if !non_empty {
        return Ok(());
    }
    if !saw_lock_name {
        return Err(ERR_HOST_START_FAILED);
    }
    let meta =
        fs::symlink_metadata(dir.join(PROFILE_LOCK_FILE)).map_err(|_| ERR_HOST_START_FAILED)?;
    validate_regular_lock_metadata(&meta)
}

fn validate_regular_lock_metadata(meta: &fs::Metadata) -> Result<(), &'static str> {
    if is_symlink_or_reparse(meta) || !meta.is_file() {
        return Err(ERR_HOST_START_FAILED);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(ERR_HOST_START_FAILED);
        }
    }
    Ok(())
}

fn open_exclusive_sqlite_lock(lock_path: &Path) -> Result<Connection, &'static str> {
    match fs::symlink_metadata(lock_path) {
        Ok(meta) => validate_regular_lock_metadata(&meta)?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(ERR_HOST_START_FAILED),
    }

    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = Connection::open_with_flags(lock_path, flags).map_err(|_| ERR_HOST_START_FAILED)?;
    // A second desktop must report profile_busy immediately.
    db.busy_timeout(Duration::ZERO)
        .map_err(|_| ERR_HOST_START_FAILED)?;

    match db.execute_batch("BEGIN EXCLUSIVE") {
        Ok(()) => {}
        Err(err) if err.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => {
            return Err(ERR_PROFILE_BUSY);
        }
        Err(_) => return Err(ERR_HOST_START_FAILED),
    }

    // Re-verify metadata after locking. On Windows SQLITE_OPEN_NOFOLLOW does not block
    // NTFS reparse points, so confirm the opened path is a regular non-reparse file.
    let meta = match fs::symlink_metadata(lock_path) {
        Ok(meta) => meta,
        Err(_) => {
            let _ = release_connection(Some(db));
            return Err(ERR_HOST_START_FAILED);
        }
    };
    if validate_regular_lock_metadata(&meta).is_err() {
        let _ = release_connection(Some(db));
        return Err(ERR_HOST_START_FAILED);
    }

    Ok(db)
}

fn release_connection(db: Option<Connection>) -> Result<(), &'static str> {
    if let Some(db) = db {
        let _ = db.execute_batch("ROLLBACK");
        db.close().map_err(|_| ERR_HOST_START_FAILED)?;
    }
    Ok(())
}

fn create_dir_all_private(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

/// Resolves symlinks and Windows junctions for existing ancestors even when trailing
/// components have not been created yet. Fails closed on broken links or stat errors.
fn canonical_existing_ancestors(path: &Path) -> Result<PathBuf, &'static str> {
    let mut current = path.to_path_buf();
    let mut missing_tail: Vec<OsString> = Vec::new();

    loop {
        match fs::canonicalize(&current) {
            Ok(real) => {
                let real = strip_verbatim_path(&real)?;
                if !missing_tail.is_empty() {
                    let meta = fs::metadata(&real).map_err(|_| ERR_HOST_START_FAILED)?;
                    if !meta.is_dir() {
                        return Err(ERR_HOST_START_FAILED);
                    }
                }
                let mut out = real;
                for segment in missing_tail.into_iter().rev() {
                    out.push(segment);
                }
                return Ok(out);
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                // Distinguish a missing path from a dangling symlink or broken junction.
                match fs::symlink_metadata(&current) {
                    Ok(_) => return Err(ERR_HOST_START_FAILED),
                    Err(meta_err) if meta_err.kind() == io::ErrorKind::NotFound => {}
                    Err(_) => return Err(ERR_HOST_START_FAILED),
                }
                let Some(name) = current.file_name().map(OsStr::to_os_string) else {
                    return Err(ERR_HOST_START_FAILED);
                };
                let Some(parent) = current.parent() else {
                    return Err(ERR_HOST_START_FAILED);
                };
                if parent == current {
                    return Err(ERR_HOST_START_FAILED);
                }
                missing_tail.push(name);
                current = parent.to_path_buf();
            }
            Err(_) => return Err(ERR_HOST_START_FAILED),
        }
    }
}

fn canonical_existing_path(path: &Path) -> Result<PathBuf, &'static str> {
    let real = fs::canonicalize(path).map_err(|_| ERR_HOST_START_FAILED)?;
    strip_verbatim_path(&real)
}

fn strip_verbatim_path(path: &Path) -> Result<PathBuf, &'static str> {
    #[cfg(windows)]
    {
        let raw = path.to_str().ok_or(ERR_HOST_START_FAILED)?;
        let stripped = strip_windows_verbatim_str(raw)?;
        normalize_windows_absolute_str(&stripped)
            .map(PathBuf::from)
            .ok_or(ERR_HOST_START_FAILED)
    }
    #[cfg(not(windows))]
    {
        normalize_unix_absolute(path)
    }
}

fn contains_nul(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().contains(&0)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().any(|unit| unit == 0)
    }
    #[cfg(not(any(unix, windows)))]
    {
        path.to_str().is_none_or(|s| s.as_bytes().contains(&0))
    }
}

fn has_parent_dir_component(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::ParentDir))
}

fn normalize_absolute_platform(path: &Path) -> Result<PathBuf, &'static str> {
    if contains_nul(path) {
        return Err(ERR_HOST_START_FAILED);
    }
    #[cfg(windows)]
    {
        let raw = path.to_str().ok_or(ERR_HOST_START_FAILED)?;
        let stripped = strip_windows_verbatim_str(raw)?;
        normalize_windows_absolute_str(&stripped)
            .map(PathBuf::from)
            .ok_or(ERR_HOST_START_FAILED)
    }
    #[cfg(not(windows))]
    {
        normalize_unix_absolute(path)
    }
}

#[cfg(not(windows))]
fn normalize_unix_absolute(path: &Path) -> Result<PathBuf, &'static str> {
    if !path.is_absolute() {
        return Err(ERR_HOST_START_FAILED);
    }
    let mut parts: Vec<&OsStr> = Vec::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(seg) => parts.push(seg),
            Component::Prefix(_) => return Err(ERR_HOST_START_FAILED),
        }
    }
    let mut out = PathBuf::from("/");
    for part in parts {
        out.push(part);
    }
    Ok(out)
}

fn same_path_platform(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        let (Some(ka), Some(kb)) = (windows_path_key_from_path(a), windows_path_key_from_path(b))
        else {
            return false;
        };
        ka == kb
    }
    #[cfg(not(windows))]
    {
        let (Ok(na), Ok(nb)) = (normalize_unix_absolute(a), normalize_unix_absolute(b)) else {
            return false;
        };
        na == nb
    }
}

fn same_or_inside_platform(candidate: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        let (Some(kc), Some(kr)) = (
            windows_path_key_from_path(candidate),
            windows_path_key_from_path(root),
        ) else {
            return false;
        };
        same_or_inside_windows_key(&kc, &kr)
    }
    #[cfg(not(windows))]
    {
        let (Ok(nc), Ok(nr)) = (
            normalize_unix_absolute(candidate),
            normalize_unix_absolute(root),
        ) else {
            return false;
        };
        nc == nr || nc.starts_with(&nr)
    }
}

#[cfg(windows)]
fn windows_path_key_from_path(path: &Path) -> Option<String> {
    let raw = path.to_str()?;
    let stripped = strip_windows_verbatim_str(raw).ok()?;
    let normalized = normalize_windows_absolute_str(&stripped)?;
    Some(normalized.to_lowercase())
}

#[cfg(any(windows, test))]
fn is_win_sep(b: u8) -> bool {
    b == b'\\' || b == b'/'
}

#[cfg(any(windows, test))]
fn is_windows_drive_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && is_win_sep(bytes[2])
}

/// Strips extended-length prefixes (`\\?\X:\...` and `\\?\UNC\host\share...`) while
/// rejecting device namespaces (`\\.\...`) and arbitrary verbatim paths.
#[cfg(any(windows, test))]
fn strip_windows_verbatim_str(value: &str) -> Result<String, &'static str> {
    if value.is_empty() || value.as_bytes().contains(&0) {
        return Err(ERR_HOST_START_FAILED);
    }
    let slashed = value.replace('/', "\\");
    if slashed.starts_with("\\\\.\\") || slashed == "\\\\." {
        return Err(ERR_HOST_START_FAILED);
    }
    if let Some(rest) = slashed.strip_prefix("\\\\?\\") {
        let rest_bytes = rest.as_bytes();
        if rest_bytes.len() >= 4 && rest_bytes[..4].eq_ignore_ascii_case(b"UNC\\") {
            let unc_tail = &rest[4..];
            let unc = format!("\\\\{unc_tail}");
            if normalize_windows_absolute_str(&unc).is_some() {
                return Ok(unc);
            }
            return Err(ERR_HOST_START_FAILED);
        }
        if is_windows_drive_path(rest) {
            return Ok(rest.to_string());
        }
        return Err(ERR_HOST_START_FAILED);
    }
    if slashed == "\\\\?" {
        return Err(ERR_HOST_START_FAILED);
    }
    Ok(slashed)
}

/// Normalizes a fully-qualified Windows path (drive `X:\...` or UNC `\\host\share\...`).
/// Rejects relative paths, drive-relative paths (`C:foo`), root-relative paths (`\foo`),
/// and device paths (`\\.\...`, `\\?\...`).
#[cfg(any(windows, test))]
fn normalize_windows_absolute_str(value: &str) -> Option<String> {
    if value.is_empty() || value.as_bytes().contains(&0) {
        return None;
    }
    let slashed = value.replace('/', "\\");
    let bytes = slashed.as_bytes();

    let (root, rest) = if is_windows_drive_path(&slashed) {
        let drive = &slashed[..2];
        (format!("{drive}\\"), &slashed[3..])
    } else if bytes.len() >= 3 && bytes[0] == b'\\' && bytes[1] == b'\\' && bytes[2] != b'\\' {
        let after_prefix = &slashed[2..];
        let mut parts = after_prefix.split('\\');
        let host = parts.next()?;
        let share = parts.next()?;
        if host.is_empty() || host == "." || host == "?" || share.is_empty() {
            return None;
        }
        let prefix_len = 2 + host.len() + 1 + share.len();
        let remainder = if prefix_len < slashed.len() {
            &slashed[prefix_len + 1..]
        } else {
            ""
        };
        (format!("\\\\{host}\\{share}\\"), remainder)
    } else {
        return None;
    };

    let mut segments: Vec<&str> = Vec::new();
    for part in rest.split('\\') {
        match part {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            seg => segments.push(seg),
        }
    }

    if segments.is_empty() {
        Some(root)
    } else {
        Some(format!("{root}{}", segments.join("\\")))
    }
}

#[cfg(any(windows, test))]
fn same_or_inside_windows_key(candidate_key: &str, root_key: &str) -> bool {
    if candidate_key == root_key {
        return true;
    }
    if root_key.ends_with('\\') {
        return candidate_key.starts_with(root_key);
    }
    candidate_key
        .strip_prefix(root_key)
        .is_some_and(|rest| rest.starts_with('\\'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let mut entropy = [0u8; 8];
            let _ = getrandom::fill(&mut entropy);
            let rand_hex = format!(
                "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                entropy[0],
                entropy[1],
                entropy[2],
                entropy[3],
                entropy[4],
                entropy[5],
                entropy[6],
                entropy[7]
            );
            let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let base = fs::canonicalize(std::env::temp_dir())
                .ok()
                .and_then(|p| strip_verbatim_path(&p).ok())
                .unwrap_or_else(std::env::temp_dir);
            let dir = base.join(format!(
                "kettu-core-profile-test-{label}-{}-{seq}-{rand_hex}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create disposable temp dir");
            Self { path: dir }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn create_dir_link(target: &Path, link: &Path) {
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .expect("run mklink /J");
            assert!(status.status.success(), "mklink /J failed");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).expect("create directory symlink");
        }
    }

    fn open_simulated_napi_lock(lock_path: &Path) -> Result<Connection, ErrorCode> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let db = Connection::open_with_flags(lock_path, flags).expect("open sqlite");
        db.busy_timeout(Duration::ZERO).expect("set busy timeout");
        match db.execute_batch("BEGIN EXCLUSIVE") {
            Ok(()) => Ok(db),
            Err(err) => Err(err.sqlite_error_code().expect("sqlite error code")),
        }
    }

    #[test]
    fn resolve_profile_defaults_and_override_precedence() {
        let tmp = TempDir::new("resolve-defaults");
        let app_data = tmp.path().join("AppData");
        let env_dir = tmp.path().join("EnvParent");
        let explicit_dir = tmp.path().join("ExplicitParent");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(&env_dir).unwrap();
        fs::create_dir_all(&explicit_dir).unwrap();

        assert_eq!(
            resolve_profile_with(None, None, &app_data, None, false),
            Ok(app_data.join(DESKTOP_DEV_PROFILE_DIR))
        );
        assert_eq!(
            resolve_profile_with(None, None, &app_data, None, true),
            Ok(app_data.join(DESKTOP_PROFILE_DIR))
        );
        assert_eq!(
            resolve_profile_with(None, Some(&env_dir), &app_data, None, false),
            Ok(env_dir.join(DESKTOP_PROFILE_DIR))
        );
        assert_eq!(
            resolve_profile_with(Some(&explicit_dir), Some(&env_dir), &app_data, None, false),
            Ok(explicit_dir.join(DESKTOP_PROFILE_DIR))
        );
        assert_eq!(
            resolve_profile_with(Some(&explicit_dir), Some(&env_dir), &app_data, None, true),
            Ok(explicit_dir.join(DESKTOP_PROFILE_DIR))
        );

        // Invalid explicit override must fail instead of falling back to env or app_data.
        assert_eq!(
            resolve_profile_with(
                Some(Path::new("relative")),
                Some(&env_dir),
                &app_data,
                None,
                true
            ),
            Err(ERR_HOST_START_FAILED)
        );
        assert_eq!(
            resolve_profile_with(Some(Path::new("")), Some(&env_dir), &app_data, None, true),
            Err(ERR_HOST_START_FAILED)
        );
        assert_eq!(
            resolve_profile_with(None, Some(Path::new("relative")), &app_data, None, false),
            Err(ERR_HOST_START_FAILED)
        );
        assert_eq!(
            resolve_profile_with(None, Some(Path::new("")), &app_data, None, false),
            Err(ERR_HOST_START_FAILED)
        );

        // Public entrypoint with explicit disposable parent never creates the profile dir.
        let resolved_dev = resolve_profile(Some(&explicit_dir), false).unwrap();
        let resolved_pkg = resolve_profile(Some(&explicit_dir), true).unwrap();
        assert_eq!(resolved_dev, explicit_dir.join(DESKTOP_PROFILE_DIR));
        assert_eq!(resolved_pkg, explicit_dir.join(DESKTOP_PROFILE_DIR));
        assert!(!resolved_dev.exists());
    }

    #[test]
    fn resolve_profile_canonicalizes_existing_ancestors_and_rejects_broken_links() {
        let tmp = TempDir::new("ancestors");
        let app_data = tmp.path().join("AppData");
        let real_parent = tmp.path().join("RealParent");
        let link_parent = tmp.path().join("LinkParent");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(&real_parent).unwrap();
        create_dir_link(&real_parent, &link_parent);

        let missing_tail = link_parent.join("not-created").join("nested");
        let resolved =
            resolve_profile_with(Some(&missing_tail), None, &app_data, None, false).unwrap();
        assert_eq!(
            resolved,
            real_parent
                .join("not-created")
                .join("nested")
                .join(DESKTOP_PROFILE_DIR)
        );
        assert!(!real_parent.join("not-created").exists());

        // A regular file as an existing ancestor must be rejected.
        let blocker_file = tmp.path().join("blocker");
        fs::write(&blocker_file, b"x").unwrap();
        assert_eq!(
            resolve_profile_with(Some(&blocker_file), None, &app_data, None, false),
            Err(ERR_HOST_START_FAILED)
        );
        assert_eq!(
            resolve_profile_with(
                Some(&blocker_file.join("child")),
                None,
                &app_data,
                None,
                false
            ),
            Err(ERR_HOST_START_FAILED)
        );

        // Broken link as an ancestor must fail closed.
        let doomed = tmp.path().join("DoomedTarget");
        let broken_link = tmp.path().join("BrokenLink");
        fs::create_dir_all(&doomed).unwrap();
        create_dir_link(&doomed, &broken_link);
        fs::remove_dir(&doomed).unwrap();
        assert_eq!(
            resolve_profile_with(
                Some(&broken_link.join("missing")),
                None,
                &app_data,
                None,
                false
            ),
            Err(ERR_HOST_START_FAILED)
        );
    }

    #[test]
    fn resolve_profile_protects_reserved_user_data_and_redirected_targets() {
        let tmp = TempDir::new("reserved");
        let app_data = tmp.path().join("AppData");
        let kettu_dir = app_data.join(RESERVED_KETTU_DIR);
        let kettu_dev_dir = app_data.join(RESERVED_KETTU_DEV_DIR);
        let custom_reserved = tmp.path().join("ReservedCustom");
        fs::create_dir_all(&kettu_dir).unwrap();
        fs::create_dir_all(&kettu_dev_dir).unwrap();
        fs::create_dir_all(&custom_reserved).unwrap();

        assert_eq!(
            resolve_profile_with(Some(&kettu_dir), None, &app_data, None, false),
            Err(ERR_HOST_START_FAILED)
        );
        assert_eq!(
            resolve_profile_with(Some(&kettu_dir.join("sub")), None, &app_data, None, true),
            Err(ERR_HOST_START_FAILED)
        );
        assert_eq!(
            resolve_profile_with(Some(&kettu_dev_dir), None, &app_data, None, false),
            Err(ERR_HOST_START_FAILED)
        );

        // Ancestor symlink/junction redirecting into reserved Kettu folder must be rejected.
        let link_to_kettu = tmp.path().join("LinkToKettu");
        create_dir_link(&kettu_dir, &link_to_kettu);
        assert_eq!(
            resolve_profile_with(Some(&link_to_kettu), None, &app_data, None, false),
            Err(ERR_HOST_START_FAILED)
        );

        // KETTU_USER_DATA protection (including surrounding whitespace).
        let padded_reserved = PathBuf::from(format!("  {}  ", custom_reserved.display()));
        assert_eq!(
            resolve_profile_with(
                Some(&custom_reserved),
                None,
                &app_data,
                Some(&padded_reserved),
                false
            ),
            Err(ERR_HOST_START_FAILED)
        );
        assert_eq!(
            resolve_profile_with(
                Some(&tmp.path().join("Allowed")),
                None,
                &app_data,
                Some(Path::new("   ")),
                false
            ),
            Ok(tmp.path().join("Allowed").join(DESKTOP_PROFILE_DIR))
        );

        // Redirected leaf profile directory must be rejected.
        let redirected_parent = tmp.path().join("RedirectedParent");
        let outside_target = tmp.path().join("OutsideTarget");
        fs::create_dir_all(&redirected_parent).unwrap();
        fs::create_dir_all(&outside_target).unwrap();
        create_dir_link(
            &outside_target,
            &redirected_parent.join(DESKTOP_PROFILE_DIR),
        );
        assert_eq!(
            resolve_profile_with(Some(&redirected_parent), None, &app_data, None, false),
            Err(ERR_HOST_START_FAILED)
        );
    }

    #[test]
    fn profile_lock_acquires_blocks_napi_contender_and_releases_via_explicit_and_raii() {
        let tmp = TempDir::new("profile-lock");
        let app_data = tmp.path().join("AppData");
        let parent = tmp.path().join("Isolated");
        fs::create_dir_all(&app_data).unwrap();
        let profile = resolve_profile_with(Some(&parent), None, &app_data, None, false).unwrap();
        assert!(!profile.exists());

        let lock = ProfileLock::acquire_with(&profile, &app_data, None).unwrap();
        assert!(profile.is_dir());
        let lock_file = profile.join(PROFILE_LOCK_FILE);
        assert!(lock_file.is_file());
        assert_eq!(lock.profile_dir(), profile.as_path());
        assert_eq!(lock.lock_path(), lock_file.as_path());

        // Debug output must never leak real filesystem paths.
        let dbg = format!("{lock:?}");
        assert!(!dbg.contains(tmp.path().to_string_lossy().as_ref()));

        // Second ProfileLock and simulated N-API contender both fail immediately with busy.
        assert_eq!(
            ProfileLock::acquire_with(&profile, &app_data, None).unwrap_err(),
            ERR_PROFILE_BUSY
        );
        assert_eq!(
            open_simulated_napi_lock(&lock_file).unwrap_err(),
            ErrorCode::DatabaseBusy
        );

        // Explicit release unlocks without removing gpui-lock.sqlite.
        lock.release().unwrap();
        assert!(lock_file.is_file());

        // While simulated N-API host holds the lock, ProfileLock reports profile_busy.
        let napi_db = open_simulated_napi_lock(&lock_file).unwrap();
        assert_eq!(
            ProfileLock::acquire_with(&profile, &app_data, None).unwrap_err(),
            ERR_PROFILE_BUSY
        );
        napi_db.close().unwrap();

        // RAII drop releases the lock automatically.
        {
            let _raii = ProfileLock::acquire_with(&profile, &app_data, None).unwrap();
            assert_eq!(
                ProfileLock::acquire_with(&profile, &app_data, None).unwrap_err(),
                ERR_PROFILE_BUSY
            );
        }
        let reacquired = ProfileLock::acquire_with(&profile, &app_data, None).unwrap();
        reacquired.release().unwrap();
    }

    #[test]
    fn profile_lock_rejects_unauthorized_unrelated_corrupt_and_redirected_profiles() {
        let tmp = TempDir::new("profile-guards");
        let app_data = tmp.path().join("AppData");
        fs::create_dir_all(&app_data).unwrap();

        // Unauthorized leaf name must fail before creating the directory.
        let wrong_name = tmp.path().join("NotOinas");
        assert_eq!(
            ProfileLock::acquire_with(&wrong_name, &app_data, None).unwrap_err(),
            ERR_HOST_START_FAILED
        );
        assert!(!wrong_name.exists());

        // Parent traversal in profile path must be rejected before creating anything.
        let traversal = tmp.path().join("a").join("..").join(DESKTOP_PROFILE_DIR);
        assert_eq!(
            ProfileLock::acquire_with(&traversal, &app_data, None).unwrap_err(),
            ERR_HOST_START_FAILED
        );

        // Reserved Kettu profile must be rejected before creating anything.
        let reserved = app_data.join(RESERVED_KETTU_DIR).join(DESKTOP_PROFILE_DIR);
        assert_eq!(
            ProfileLock::acquire_with(&reserved, &app_data, None).unwrap_err(),
            ERR_HOST_START_FAILED
        );
        assert!(!reserved.exists());

        // Non-empty existing directory without gpui-lock.sqlite must remain untouched.
        let unrelated = tmp.path().join("OtherParent").join(DESKTOP_PROFILE_DIR);
        fs::create_dir_all(unrelated.join("keep")).unwrap();
        assert_eq!(
            ProfileLock::acquire_with(&unrelated, &app_data, None).unwrap_err(),
            ERR_HOST_START_FAILED
        );
        assert!(!unrelated.join(PROFILE_LOCK_FILE).exists());
        assert!(unrelated.join("keep").is_dir());

        // Existing directory with a subdirectory named gpui-lock.sqlite must be rejected.
        let dir_lock = tmp.path().join("DirLockParent").join(DESKTOP_PROFILE_DIR);
        fs::create_dir_all(dir_lock.join(PROFILE_LOCK_FILE)).unwrap();
        assert_eq!(
            ProfileLock::acquire_with(&dir_lock, &app_data, None).unwrap_err(),
            ERR_HOST_START_FAILED
        );

        // Existing directory with a corrupt non-SQLite gpui-lock.sqlite must be rejected.
        let corrupt = tmp.path().join("CorruptParent").join(DESKTOP_PROFILE_DIR);
        fs::create_dir_all(&corrupt).unwrap();
        fs::write(corrupt.join(PROFILE_LOCK_FILE), b"not-a-sqlite-header").unwrap();
        assert_eq!(
            ProfileLock::acquire_with(&corrupt, &app_data, None).unwrap_err(),
            ERR_HOST_START_FAILED
        );

        // Redirected profile directory (junction/symlink) must be rejected without writing to target.
        let redirected_parent = tmp.path().join("RedirParent");
        let target = tmp.path().join("RedirTarget");
        fs::create_dir_all(&redirected_parent).unwrap();
        fs::create_dir_all(&target).unwrap();
        let redirected_profile = redirected_parent.join(DESKTOP_PROFILE_DIR);
        create_dir_link(&target, &redirected_profile);
        assert_eq!(
            ProfileLock::acquire_with(&redirected_profile, &app_data, None).unwrap_err(),
            ERR_HOST_START_FAILED
        );
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);

        // Existing empty directory and existing initialized directory with 0-byte lock file succeed.
        let empty_profile = tmp.path().join("EmptyParent").join(DESKTOP_PROFILE_DIR);
        fs::create_dir_all(&empty_profile).unwrap();
        let lock = ProfileLock::acquire_with(&empty_profile, &app_data, None).unwrap();
        lock.release().unwrap();

        let existing_profile = tmp.path().join("InitParent").join(DESKTOP_PROFILE_DIR);
        fs::create_dir_all(existing_profile.join("state")).unwrap();
        fs::write(existing_profile.join(PROFILE_LOCK_FILE), b"").unwrap();
        let lock = ProfileLock::acquire_with(&existing_profile, &app_data, None).unwrap();
        lock.release().unwrap();
    }

    #[test]
    fn broker_lock_protects_sidecar_handoff_and_separates_profile_names() {
        let tmp = TempDir::new("broker-lock");
        let app_data = tmp.path().join("AppData");
        let parent = tmp.path().join("SharedParent");
        fs::create_dir_all(&app_data).unwrap();

        let prod_profile = parent.join(DESKTOP_PROFILE_DIR);
        let dev_profile = parent.join(DESKTOP_DEV_PROFILE_DIR);

        // Acquiring BrokerLock creates the lock in the resolved parent, NOT inside the profile.
        let broker = BrokerLock::acquire_with(&prod_profile, &app_data, None).unwrap();
        assert!(!prod_profile.exists());
        assert_eq!(broker.lock_path().parent(), Some(parent.as_path()));
        assert!(broker.lock_path().is_file());

        // Debug output must never leak real filesystem paths.
        let dbg = format!("{broker:?}");
        assert!(!dbg.contains(tmp.path().to_string_lossy().as_ref()));

        // A second BrokerLock for the same profile is immediately rejected as profile_busy.
        assert_eq!(
            BrokerLock::acquire_with(&prod_profile, &app_data, None).unwrap_err(),
            ERR_PROFILE_BUSY
        );

        // A sibling profile with a different name (Oinas Dev) in the same parent does not collide.
        let dev_broker = BrokerLock::acquire_with(&dev_profile, &app_data, None).unwrap();
        assert_ne!(broker.lock_path(), dev_broker.lock_path());
        dev_broker.release().unwrap();

        // An ancestor junction/symlink alias to the same parent cannot bypass BrokerLock.
        let alias_parent = tmp.path().join("AliasParent");
        create_dir_link(&parent, &alias_parent);
        assert_eq!(
            BrokerLock::acquire_with(&alias_parent.join(DESKTOP_PROFILE_DIR), &app_data, None)
                .unwrap_err(),
            ERR_PROFILE_BUSY
        );

        // Acquire normal ProfileLock alongside BrokerLock, then simulate handoff to Node sidecar.
        let profile_lock = ProfileLock::acquire_with(&prod_profile, &app_data, None).unwrap();
        let profile_lock_path = profile_lock.lock_path().to_path_buf();

        // Release ProfileLock before spawning sidecar while keeping BrokerLock held.
        profile_lock.release().unwrap();
        assert_eq!(
            BrokerLock::acquire_with(&prod_profile, &app_data, None).unwrap_err(),
            ERR_PROFILE_BUSY
        );

        // Node sidecar acquires gpui-lock.sqlite cleanly.
        let sidecar_db = open_simulated_napi_lock(&profile_lock_path).unwrap();
        assert_eq!(
            ProfileLock::acquire_with(&prod_profile, &app_data, None).unwrap_err(),
            ERR_PROFILE_BUSY
        );
        assert_eq!(
            BrokerLock::acquire_with(&prod_profile, &app_data, None).unwrap_err(),
            ERR_PROFILE_BUSY
        );

        // After sidecar exits, Rust reacquires ProfileLock cleanly.
        sidecar_db.close().unwrap();
        let reacquired = ProfileLock::acquire_with(&prod_profile, &app_data, None).unwrap();
        reacquired.release().unwrap();

        // Release BrokerLock explicitly, then verify RAII Drop also releases it.
        broker.release().unwrap();
        {
            let _raii = BrokerLock::acquire_with(&prod_profile, &app_data, None).unwrap();
            assert_eq!(
                BrokerLock::acquire_with(&prod_profile, &app_data, None).unwrap_err(),
                ERR_PROFILE_BUSY
            );
        }
        let final_broker = BrokerLock::acquire_with(&prod_profile, &app_data, None).unwrap();
        final_broker.release().unwrap();
    }

    #[test]
    fn broker_lock_rejects_tampered_lock_path_and_invalid_profiles() {
        let tmp = TempDir::new("broker-guards");
        let app_data = tmp.path().join("AppData");
        let parent = tmp.path().join("Parent");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(&parent).unwrap();

        // Directory or reparse point at the broker lock path must fail closed.
        let decoy_target = tmp.path().join("DecoyTarget");
        fs::create_dir_all(&decoy_target).unwrap();
        create_dir_link(&decoy_target, &parent.join(BROKER_LOCK_OINAS));
        assert_eq!(
            BrokerLock::acquire_with(&parent.join(DESKTOP_PROFILE_DIR), &app_data, None)
                .unwrap_err(),
            ERR_HOST_START_FAILED
        );
        assert_eq!(fs::read_dir(&decoy_target).unwrap().count(), 0);

        // Unrelated non-empty existing profile must fail before creating a broker lock.
        let unrelated_parent = tmp.path().join("UnrelatedParent");
        fs::create_dir_all(
            unrelated_parent
                .join(DESKTOP_PROFILE_DIR)
                .join("foreign-data"),
        )
        .unwrap();
        assert_eq!(
            BrokerLock::acquire_with(&unrelated_parent.join(DESKTOP_PROFILE_DIR), &app_data, None)
                .unwrap_err(),
            ERR_HOST_START_FAILED
        );
        assert!(!unrelated_parent.join(BROKER_LOCK_OINAS).exists());

        // Reserved profile path must fail before creating a broker lock.
        let reserved_profile = app_data.join(RESERVED_KETTU_DIR).join(DESKTOP_PROFILE_DIR);
        assert_eq!(
            BrokerLock::acquire_with(&reserved_profile, &app_data, None).unwrap_err(),
            ERR_HOST_START_FAILED
        );
    }

    #[test]
    fn windows_path_normalization_and_containment_rules() {
        assert_eq!(
            normalize_windows_absolute_str(r"C:\Users\Alice\AppData\Roaming\"),
            Some(r"C:\Users\Alice\AppData\Roaming".to_string())
        );
        assert_eq!(
            normalize_windows_absolute_str("c:/Users/./Alice/tmp/../AppData"),
            Some(r"c:\Users\Alice\AppData".to_string())
        );
        assert_eq!(
            normalize_windows_absolute_str(r"C:\"),
            Some(r"C:\".to_string())
        );
        assert_eq!(
            normalize_windows_absolute_str(r"\\server\share\dir\"),
            Some(r"\\server\share\dir".to_string())
        );
        assert_eq!(
            normalize_windows_absolute_str(r"\\server\share"),
            Some(r"\\server\share\".to_string())
        );

        assert_eq!(
            strip_windows_verbatim_str(r"\\?\C:\Users\Alice"),
            Ok(r"C:\Users\Alice".to_string())
        );
        assert_eq!(
            strip_windows_verbatim_str(r"\\?\UNC\server\share\dir"),
            Ok(r"\\server\share\dir".to_string())
        );
        assert_eq!(
            strip_windows_verbatim_str(r"\\.\PhysicalDrive0"),
            Err(ERR_HOST_START_FAILED)
        );
        assert_eq!(
            strip_windows_verbatim_str(r"\\?\GLOBALROOT\Device\Harddisk0"),
            Err(ERR_HOST_START_FAILED)
        );

        // Relative, drive-relative, root-relative, and incomplete UNC paths are rejected.
        for bad in [
            "",
            "relative",
            r"\rooted-without-drive",
            "C:drive-relative",
            r"\\server-only",
            r"\\.\pipe\test",
        ] {
            assert_eq!(normalize_windows_absolute_str(bad), None, "input: {bad}");
        }

        // Case-insensitive containment without prefix collisions.
        assert!(same_or_inside_windows_key(
            r"c:\appdata\kettu",
            r"c:\appdata\kettu"
        ));
        assert!(same_or_inside_windows_key(
            r"c:\appdata\kettu\oinas",
            r"c:\appdata\kettu"
        ));
        assert!(!same_or_inside_windows_key(
            r"c:\appdata\kettu dev\oinas",
            r"c:\appdata\kettu"
        ));
        assert!(same_or_inside_windows_key(r"c:\oinas", r"c:\"));
    }

    #[test]
    fn public_api_end_to_end_with_disposable_profile() {
        let tmp = TempDir::new("public-e2e");
        let parent = tmp.path().join("DisposableParent");
        let profile = resolve_profile(Some(&parent), false).unwrap();
        assert_eq!(profile, parent.join(DESKTOP_PROFILE_DIR));
        assert!(!profile.exists());

        let broker = BrokerLock::acquire(&profile).unwrap();
        assert!(!profile.exists());
        assert_eq!(BrokerLock::acquire(&profile).unwrap_err(), ERR_PROFILE_BUSY);

        let lock = ProfileLock::acquire(&profile).unwrap();
        assert!(profile.join(PROFILE_LOCK_FILE).is_file());
        assert_eq!(
            ProfileLock::acquire(&profile).unwrap_err(),
            ERR_PROFILE_BUSY
        );

        lock.release().unwrap();
        broker.release().unwrap();
    }
}
