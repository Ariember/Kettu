//! File pickers return local paths to GPUI only. The live sidecar receives no
//! such path. Its single-use directory holds a single regular file, "payload".
use crate::ui::Theme;
use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::SystemTime,
};

pub(super) const LIMIT: u64 = 1024 * 1024 * 1024;
const TEMP_PREFIX: &str = "kettu-gpui-transfer-";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    Invalid,
    Oversize,
    Exists,
    Io,
    Cancelled,
    Picker,
}

impl Failure {
    pub(super) fn message(self, t: Theme) -> &'static str {
        match self {
            Self::Picker => t.tr("Could not open the file picker.", "无法打开文件选择框。"),
            Self::Invalid => t.tr("Choose a regular file that has not changed. Links and protected files are unavailable.", "请选择未更改的普通文件。不可使用链接或受保护的文件。"),
            Self::Oversize => t.tr("Temporary transfers are limited to 1 GiB per file or archive.", "每个中转文件或压缩包最大为 1 GiB。"),
            Self::Exists => t.tr("The destination exists. Choose a new filename.", "目标文件已存在，请另选文件名。"),
            Self::Io => t.tr("Could not copy the file. Check disk space and access.", "无法复制文件。请检查可用空间与权限。"),
            Self::Cancelled => t.tr("Cancelled", "已取消"),
        }
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::AlreadyExists {
            Self::Exists
        } else {
            Self::Io
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Upload {
    path: PathBuf,
    pub(super) name: String,
    pub(super) bytes: u64,
    modified: SystemTime,
}

fn regular(path: &Path) -> Result<Metadata, Failure> {
    let info = fs::symlink_metadata(path)?;
    if !info.is_file() || info.is_symlink() {
        return Err(Failure::Invalid);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if info.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return Err(Failure::Invalid);
        }
    }
    if info.len() > LIMIT {
        return Err(Failure::Oversize);
    }
    Ok(info)
}

fn usable_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name.trim() == name
        && !name.ends_with('.')
        && !name.contains(['\\', '/', ':', '*', '?', '<', '>', '|', '"'])
        && !name.chars().any(|c| {
            c.is_control()
                || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200e}'|'\u{200f}')
        })
        && !matches!(
            name.split('.')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str(),
            "con"
                | "prn"
                | "aux"
                | "nul"
                | "com1"
                | "com2"
                | "com3"
                | "com4"
                | "com5"
                | "com6"
                | "com7"
                | "com8"
                | "com9"
                | "lpt1"
                | "lpt2"
                | "lpt3"
                | "lpt4"
                | "lpt5"
                | "lpt6"
                | "lpt7"
                | "lpt8"
                | "lpt9"
        )
}

pub(super) fn suggestion(name: &str, archive: bool) -> String {
    let suggested = if archive {
        format!("{name}.zip")
    } else {
        name.to_owned()
    };
    if usable_name(&suggested) {
        suggested
    } else if archive {
        "archive.zip".into()
    } else {
        "download".into()
    }
}

impl Upload {
    pub(super) fn prepare(path: PathBuf) -> Result<Self, Failure> {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| usable_name(s))
            .ok_or(Failure::Invalid)?
            .to_owned();
        let info = regular(&path)?;
        Ok(Self {
            path,
            name,
            bytes: info.len(),
            modified: info.modified()?,
        })
    }
    pub(super) fn stage(&self, directory: &Path, cancelled: &AtomicBool) -> Result<(), Failure> {
        let path = payload(directory)?;
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut target = options.open(path)?;
        copy(
            &self.path,
            self.bytes,
            Some(self.modified),
            &mut target,
            cancelled,
        )
    }
}

fn payload(directory: &Path) -> Result<PathBuf, Failure> {
    let suffix = directory
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix(TEMP_PREFIX))
        .ok_or(Failure::Invalid)?;
    if suffix.len() != 6
        || !suffix.bytes().all(|c| c.is_ascii_alphanumeric())
        || !directory.is_absolute()
    {
        return Err(Failure::Invalid);
    }
    let parent = directory.parent().ok_or(Failure::Invalid)?.canonicalize()?;
    let approved = std::iter::once(std::env::temp_dir())
        .chain(
            ["TMP", "TEMP", "TMPDIR"]
                .into_iter()
                .filter_map(std::env::var_os)
                .map(PathBuf::from),
        )
        .any(|dir| dir.canonicalize().is_ok_and(|root| root == parent));
    if !approved
        || !fs::symlink_metadata(directory)?.is_dir()
        || directory.canonicalize()?.parent() != Some(&parent)
    {
        return Err(Failure::Invalid);
    }
    Ok(directory.join("payload"))
}

fn copy(
    source: &Path,
    bytes: u64,
    modified: Option<SystemTime>,
    target: &mut File,
    cancelled: &AtomicBool,
) -> Result<(), Failure> {
    if bytes > LIMIT {
        return Err(Failure::Oversize);
    }
    let before = regular(source)?;
    let mut file = File::open(source)?;
    let opened = file.metadata()?;
    if !opened.is_file()
        || opened.len() != bytes
        || before.len() != bytes
        || before.modified()? != opened.modified()?
        || modified.is_some_and(|m| opened.modified().ok() != Some(m))
    {
        return Err(Failure::Invalid);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != opened.dev() || before.ino() != opened.ino() {
            return Err(Failure::Invalid);
        }
    }
    let mut buffer = vec![0; 64 * 1024];
    let mut copied = 0;
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(Failure::Cancelled);
        }
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        copied += n as u64;
        if copied > bytes {
            return Err(Failure::Invalid);
        }
        target.write_all(&buffer[..n])?;
    }
    if copied != bytes || file.metadata()?.modified()? != opened.modified()? {
        return Err(Failure::Invalid);
    }
    target.sync_all()?;
    Ok(())
}

pub(super) fn save(
    directory: &Path,
    destination: &Path,
    bytes: u64,
    cancelled: &AtomicBool,
) -> Result<(), Failure> {
    let source = payload(directory)?;
    let parent = destination.parent().ok_or(Failure::Invalid)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    copy(&source, bytes, None, temp.as_file_mut(), cancelled)?;
    if cancelled.load(Ordering::Acquire) {
        return Err(Failure::Cancelled);
    }
    temp.persist_noclobber(destination)
        .map_err(|e| Failure::from(e.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_and_save_use_only_private_payload_and_never_replace_an_existing_file() {
        let local = tempfile::tempdir().unwrap();
        let remote = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .rand_bytes(6)
            .tempdir()
            .unwrap();
        let source = local.path().join("one.txt");
        let destination = local.path().join("two.txt");
        fs::write(&source, b"sample").unwrap();
        let upload = Upload::prepare(source.clone()).unwrap();
        let stop = AtomicBool::new(false);
        assert_eq!(upload.stage(local.path(), &stop), Err(Failure::Invalid));
        upload.stage(remote.path(), &stop).unwrap();
        assert_eq!(upload.stage(remote.path(), &stop), Err(Failure::Exists));
        assert_eq!(fs::read(remote.path().join("payload")).unwrap(), b"sample");
        assert_eq!(
            save(remote.path(), &destination, 10, &stop),
            Err(Failure::Invalid)
        );
        assert!(!destination.exists());
        save(remote.path(), &destination, 6, &stop).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"sample");
        fs::write(&destination, b"original").unwrap();
        assert_eq!(
            save(remote.path(), &destination, 6, &stop),
            Err(Failure::Exists)
        );
        assert_eq!(fs::read(&destination).unwrap(), b"original");
        stop.store(true, Ordering::Release);
        assert_eq!(
            save(remote.path(), &local.path().join("cancelled"), 6, &stop),
            Err(Failure::Cancelled)
        );
        assert_eq!(fs::read_dir(local.path()).unwrap().count(), 2);
    }

    #[test]
    fn changed_sources_are_rejected_and_remote_names_cannot_choose_a_location() {
        let local = tempfile::tempdir().unwrap();
        let remote = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .rand_bytes(6)
            .tempdir()
            .unwrap();
        let source = local.path().join("one.txt");
        fs::write(&source, b"sample").unwrap();
        let upload = Upload::prepare(source.clone()).unwrap();
        fs::write(&source, b"changed").unwrap();
        assert_eq!(
            upload.stage(remote.path(), &AtomicBool::new(false)),
            Err(Failure::Invalid)
        );
        assert_eq!(suggestion("../outside", false), "download");
        assert_eq!(suggestion("C:\\temp\\path", true), "archive.zip");
        assert_eq!(suggestion("con.txt", false), "download");
        assert_eq!(suggestion("笔记", true), "笔记.zip");
    }
}
