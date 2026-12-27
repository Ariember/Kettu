//! Only explicit native selections reach this module. Project entries keep
//! their relative path. External paths can be granted only on this computer.
use super::super::{ATTACHMENT_LIMIT, normalize_canonical_path, same_canonical_path};
use super::preview::ImagePreview;
use crate::files_live;
use serde::{Serialize, Serializer};
use std::{
    fmt,
    fs::{self, Metadata, OpenOptions},
    io::Read,
    path::{Component, Path, PathBuf},
    sync::{Arc, Weak},
    time::UNIX_EPOCH,
};

pub(super) const MAX_BYTES: u64 = 20 * 1024 * 1024;
// The live host reads at most 7 MiB per line. 3.75 MiB becomes 5 MiB of
// base64, leaving space for 256 Ki UTF-16 units even with JSON escapes.
pub(in crate::composer) const COPY_BYTES: u64 = 15 * 1024 * 1024 / 4;
const RETAINED_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
struct Bytes(Arc<[u8]>);

impl fmt::Debug for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Bytes").field(&self.0.len()).finish()
    }
}

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // The pipe writer runs off the UI thread. Keep one shared copy in
        // drafts, the pending request and cancellation history until then.
        serializer.serialize_str(&crate::base64::encode_base64(&self.0))
    }
}

#[derive(Clone, PartialEq, Eq, Serialize)]
struct LocalPath(String);

impl LocalPath {
    fn new(path: &str) -> Result<Self, Problem> {
        // The live adapter limits localPath to 4096 JavaScript string units.
        if path.encode_utf16().count() > 4096 {
            return Err(Problem::Restricted);
        }
        Ok(Self(path.to_owned()))
    }
}

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Source {
    Local {
        #[serde(rename = "localPath")]
        local_path: LocalPath,
        size: Option<u64>,
        modified: i64,
    },
    #[serde(rename = "localImage")]
    LocalImage {
        #[serde(rename = "localPath")]
        local_path: LocalPath,
        size: u64,
        modified: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        thumb: Option<String>,
    },
    File {
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        size: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        modified: Option<i64>,
    },
    Image {
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        size: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        modified: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        thumb: Option<String>,
    },
    Folder {
        path: String,
    },
    Copy {
        name: String,
        data: Bytes,
    },
    Picture {
        name: String,
        data: Bytes,
        #[serde(skip_serializing_if = "Option::is_none")]
        thumb: Option<String>,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub(in crate::composer) struct Selection {
    // Never let changing a draft's project retarget an existing selection.
    #[serde(skip)]
    project: Option<String>,
    #[serde(flatten)]
    source: Source,
}

impl fmt::Debug for Selection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Selection")
            .field("folder", &self.folder())
            .field("image", &self.image())
            .field("size", &self.size())
            .finish_non_exhaustive()
    }
}

impl Selection {
    pub(in crate::composer) fn needs_project(&self) -> bool {
        self.project.is_some()
    }

    pub(in crate::composer) fn folder(&self) -> bool {
        matches!(
            self.source,
            Source::Folder { .. } | Source::Local { size: None, .. }
        )
    }

    pub(in crate::composer) fn image(&self) -> bool {
        matches!(
            self.source,
            Source::Image { .. } | Source::LocalImage { .. } | Source::Picture { .. }
        )
    }

    pub(in crate::composer) fn location(&self) -> &str {
        match &self.source {
            Source::Local { local_path, .. } | Source::LocalImage { local_path, .. } => {
                local_path.0.rsplit(['/', '\\']).next().unwrap_or_default()
            }
            Source::File { path, .. } | Source::Image { path, .. } | Source::Folder { path } => {
                path
            }
            Source::Copy { name, .. } | Source::Picture { name, .. } => name,
        }
    }

    pub(super) fn name(&self) -> &str {
        let path = self.location();
        path.rsplit('/').next().unwrap_or(path)
    }

    pub(in crate::composer) fn copy(&self) -> Option<&Arc<[u8]>> {
        match &self.source {
            Source::Copy { data, .. } | Source::Picture { data, .. } => Some(&data.0),
            _ => None,
        }
    }

    // Thumbnails share the wire's base64 allowance with copies. Drop optional
    // previews only from the outgoing batch, leaving the editable draft intact.
    pub(in crate::composer) fn fit_wire_thumbnails(items: &mut [Self]) {
        let encoded: usize = items
            .iter()
            .filter_map(Self::copy)
            .map(|data| data.len().div_ceil(3) * 4)
            .sum();
        let mut left = ((COPY_BYTES as usize).div_ceil(3) * 4).saturating_sub(encoded);
        for item in items {
            let thumb = match &mut item.source {
                Source::LocalImage { thumb, .. }
                | Source::Image { thumb, .. }
                | Source::Picture { thumb, .. } => thumb,
                _ => continue,
            };
            let len = thumb.as_ref().map_or(0, String::len);
            if len > left {
                *thumb = None;
            } else {
                left -= len;
            }
        }
    }

    pub(super) fn size(&self) -> u64 {
        match &self.source {
            Source::Image { size, .. } | Source::File { size, .. } | Source::Local { size, .. } => {
                size.unwrap_or(0)
            }
            Source::LocalImage { size, .. } => *size,
            Source::Folder { .. } => 0,
            Source::Copy { data, .. } | Source::Picture { data, .. } => data.0.len() as u64,
        }
    }

    pub(super) fn is_remote_project(&self) -> bool {
        matches!(
            &self.source,
            Source::File { size: None, .. } | Source::Image { size: None, .. }
        )
    }

    /// Creates a validated remote project-relative attachment selection without touching local disk.
    /// The remote host performs canonical containment, file kind, and size verification on send.
    pub(super) fn from_remote_project(
        project: &str,
        rel_path: String,
        is_dir: bool,
        is_image: bool,
    ) -> Result<Self, Problem> {
        if project.is_empty()
            || files_live::relative_path("", &rel_path).as_deref() != Some(rel_path.as_str())
        {
            return Err(Problem::Restricted);
        }
        if rel_path.split('/').any(restricted) {
            return Err(Problem::Restricted);
        }
        let source = if is_dir {
            Source::Folder { path: rel_path }
        } else if is_image {
            Source::Image {
                path: rel_path,
                size: None,
                modified: None,
                thumb: None,
            }
        } else {
            Source::File {
                path: rel_path,
                size: None,
                modified: None,
            }
        };
        Ok(Self {
            project: Some(project.to_owned()),
            source,
        })
    }

    pub(super) fn from_bytes(name: String, bytes: Vec<u8>, image: bool) -> Result<Self, Problem> {
        Self::from_bytes_with_thumb(name, bytes, image, None)
    }

    pub(super) fn from_image_bytes(
        name: String,
        bytes: Vec<u8>,
        thumb: Option<String>,
    ) -> Result<Self, Problem> {
        Self::from_bytes_with_thumb(name, bytes, true, thumb)
    }

    fn from_bytes_with_thumb(
        name: String,
        bytes: Vec<u8>,
        image: bool,
        thumb: Option<String>,
    ) -> Result<Self, Problem> {
        if bytes.len() as u64 > COPY_BYTES {
            return Err(Problem::CopySize);
        }
        if image && !model_image(&bytes) {
            return Err(Problem::Image);
        }
        let valid_thumb = thumb.filter(|url| super::host_sync::is_valid_thumb_data_url(url));
        let data = Bytes(bytes.into());
        Ok(Self {
            project: None,
            source: if image {
                Source::Picture {
                    name,
                    data,
                    thumb: valid_thumb,
                }
            } else {
                Source::Copy { name, data }
            },
        })
    }

    pub(super) fn replace_filename_ext(name: &str, ext: &str) -> String {
        let stem = name
            .rsplit_once('.')
            .filter(|(head, tail)| !head.is_empty() && !tail.is_empty() && tail.len() <= 5)
            .map_or(name, |(head, _)| head);
        format!("{stem}.{ext}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Problem {
    Limit,
    Size,
    CopySize,
    Retained,
    Unavailable,
    Restricted,
    Unsupported,
    Folder,
    Project,
    Image,
    Loading,
}

impl From<std::io::Error> for Problem {
    fn from(_: std::io::Error) -> Self {
        Self::Unavailable
    }
}

pub(super) fn check<'a>(
    project: &str,
    count: usize,
    items: impl Iterator<Item = &'a Selection>,
) -> Result<(), Problem> {
    if count > ATTACHMENT_LIMIT {
        return Err(Problem::Limit);
    }
    let mut total = 0;
    let mut copied = 0;
    for item in items {
        if item.project.as_deref().is_some_and(|root| root != project) {
            return Err(Problem::Project);
        }
        // Ordinary disk files are references. Only images and copies carry payloads.
        if !item.image() && item.copy().is_none() {
            continue;
        }
        let size = item.size();
        if item.copy().is_some() {
            copied += size;
        }
        if copied > COPY_BYTES || (item.image() && size > COPY_BYTES) {
            return Err(Problem::CopySize);
        }
        total += size;
        if total > MAX_BYTES {
            return Err(Problem::Size);
        }
    }
    Ok(())
}

pub(super) fn remember_copies(
    retained: &mut Vec<Weak<[u8]>>,
    items: &[Selection],
) -> Result<(), Problem> {
    retained.retain(|item| item.strong_count() != 0);
    let held: usize = retained
        .iter()
        .filter_map(Weak::upgrade)
        .map(|data| data.len())
        .sum();
    let extra: usize = items
        .iter()
        .filter_map(Selection::copy)
        .map(|data| data.len())
        .sum();
    if held + extra > RETAINED_BYTES {
        return Err(Problem::Retained);
    }
    retained.extend(items.iter().filter_map(Selection::copy).map(Arc::downgrade));
    Ok(())
}

fn model_image(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"\xff\xd8\xff")
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"))
}

fn restricted(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or_default().trim_end();
    name.is_empty()
        || name.encode_utf16().count() > 255
        || name.ends_with(['.', ' '])
        || name.contains(['\\', '/', ':', '<', '>', '"', '|', '?', '*'])
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        || matches!(stem, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || ["com", "lpt"].iter().any(|prefix| {
            stem.strip_prefix(prefix)
                .is_some_and(|tail| tail.chars().count() == 1 && "0123456789¹²³".contains(tail))
        })
        || matches!(
            lower.as_str(),
            ".git"
                | ".env"
                | ".npmrc"
                | ".netrc"
                | ".pypirc"
                | ".git-credentials"
                | ".ssh"
                | ".aws"
                | ".gnupg"
                | "id_rsa"
                | "id_dsa"
                | "id_ecdsa"
                | "id_ed25519"
                | "credentials.json"
        )
        || lower.starts_with(".env.")
        || lower.starts_with("git~")
        || [".pem", ".key", ".p12", ".pfx"]
            .iter()
            .any(|ext| lower.ends_with(ext))
}

fn safe_path(path: &Path) -> bool {
    if !path.is_absolute() || path.file_name().is_none() {
        return false;
    }
    path.components().all(|part| match part {
        Component::Prefix(prefix) => matches!(prefix.kind(), std::path::Prefix::Disk(_)),
        Component::RootDir => true,
        Component::Normal(name) => name.to_str().is_some_and(|name| !restricted(name)),
        _ => false,
    })
}

fn linked(info: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        info.is_symlink()
    }
}

#[cfg(windows)]
fn verify_file_handle(file: &fs::File, path: &Path) -> Result<(), Problem> {
    use std::os::windows::{ffi::OsStringExt as _, io::AsRawHandle as _};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_NAME_NORMALIZED, GetFileInformationByHandle,
        GetFinalPathNameByHandleW,
    };
    let handle = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut name = vec![0_u16; 32_768];
    // SAFETY: file keeps the handle open, both output buffers are writable,
    // and the supplied length counts UTF-16 elements, including room for NUL.
    let length = unsafe {
        if GetFileInformationByHandle(handle, &mut info) == 0 {
            return Err(Problem::Unavailable);
        }
        GetFinalPathNameByHandleW(
            handle,
            name.as_mut_ptr(),
            name.len() as u32,
            FILE_NAME_NORMALIZED,
        )
    } as usize;
    if length == 0 || length >= name.len() || info.nNumberOfLinks != 1 {
        return Err(Problem::Restricted);
    }
    let actual = normalize_canonical_path(std::ffi::OsString::from_wide(&name[..length]).into());
    if !same_canonical_path(path, &actual) {
        return Err(Problem::Restricted);
    }
    Ok(())
}

fn checked_file(path: &Path, before: &Metadata) -> Result<fs::File, Problem> {
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        open.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = open.open(path)?;
    #[cfg(windows)]
    verify_file_handle(&file, path)?;
    let info = file.metadata()?;
    if !info.is_file()
        || linked(&info)
        || info.len() != before.len()
        || info.modified()? != before.modified()?
    {
        return Err(Problem::Unavailable);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if info.nlink() != 1 || info.dev() != before.dev() || info.ino() != before.ino() {
            return Err(Problem::Restricted);
        }
    }
    Ok(file)
}

fn read_copy(path: &Path, info: &Metadata, remaining: u64) -> Result<Vec<u8>, Problem> {
    if info.len() > remaining {
        return Err(Problem::CopySize);
    }
    let file = checked_file(path, info)?;
    let mut data = Vec::with_capacity(info.len() as usize);
    (&file).take(info.len() + 1).read_to_end(&mut data)?;
    if data.len() as u64 != info.len() || file.metadata()?.modified()? != info.modified()? {
        return Err(Problem::Unavailable);
    }
    Ok(data)
}

fn inspect_path(path: &Path) -> Result<(PathBuf, Metadata), Problem> {
    if !safe_path(path) {
        return Err(Problem::Restricted);
    }
    // Inspect parents from the drive down. Resolving the whole path first
    // could follow a directory junction to a network share before rejecting it.
    let parents: Vec<_> = path.ancestors().skip(1).collect();
    for parent in parents.into_iter().rev() {
        let info = fs::symlink_metadata(parent)?;
        if !info.is_dir() || linked(&info) {
            return Err(Problem::Restricted);
        }
    }
    let info = fs::symlink_metadata(path)?;
    if linked(&info) || (!info.is_file() && !info.is_dir()) {
        return Err(Problem::Restricted);
    }
    let canonical = normalize_canonical_path(fs::canonicalize(path)?);
    if !same_canonical_path(path, &canonical) || !safe_path(&canonical) {
        return Err(Problem::Restricted);
    }
    Ok((canonical, info))
}

pub(crate) fn local_file_link(path: &Path) -> Option<(String, u64)> {
    let (canonical, info) = inspect_path(path).ok()?;
    if !info.is_file() {
        return None;
    }
    checked_file(&canonical, &info).ok()?;
    let uri = url::Url::from_file_path(canonical).ok()?;
    Some((uri.into(), info.len()))
}

/// None means the session is remote. A local, projectless draft uses Some("").
pub(super) fn selected(
    path: &Path,
    local_project: Option<&str>,
    remaining: u64,
) -> Result<(Selection, Option<ImagePreview>), Problem> {
    let (canonical, info) = inspect_path(path)?;
    let absolute = canonical.to_str().ok_or(Problem::Restricted)?;
    let name = canonical
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(Problem::Restricted)?;
    let root = local_project.filter(|project| !project.is_empty());
    let relative = root.and_then(|project| files_live::relative_path(project, absolute));
    if relative.is_none()
        && root.is_some_and(|project| {
            canonical.starts_with(project) && canonical.as_path() != Path::new(project)
        })
    {
        return Err(Problem::Restricted);
    }
    let project = relative.as_ref().and(root).map(str::to_owned);
    let modified = info
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Problem::Unavailable)?
        .as_millis() as i64;
    let size = info.len();
    let image = info.is_file()
        && matches!(
            canonical
                .extension()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("png" | "jpg" | "jpeg" | "gif" | "webp")
        );
    if image && size > MAX_BYTES {
        return Err(Problem::Size);
    }
    let mut preview = None;
    let source = if image {
        let data = read_copy(&canonical, &info, MAX_BYTES)?;
        if !model_image(&data) {
            return Err(Problem::Image);
        }
        let limit = if local_project.is_some() {
            COPY_BYTES
        } else {
            remaining
        };
        let needs_scale = size > limit
            || super::preview::parse_image_dimensions(&data).is_some_and(|(w, h)| {
                w > super::host_sync::IMAGE_SIDE || h > super::host_sync::IMAGE_SIDE
            });
        if needs_scale
            && let Some(scaled) =
                super::host_sync::scale_image_for_attachment(&data, remaining as usize)
        {
            let renamed = Selection::replace_filename_ext(name, scaled.extension);
            let selection =
                Selection::from_image_bytes(renamed, scaled.bytes, scaled.thumb_data_url)?;
            let preview = selection.copy().cloned().and_then(ImagePreview::from_bytes);
            return Ok((selection, preview));
        }
        // Unscaled local images do not consume the shared copy budget.
        // A failed conversion must not bypass it for an oversized image.
        if needs_scale && size > remaining {
            return Err(Problem::CopySize);
        }
        let thumb = if relative.is_none() {
            super::host_sync::build_image_thumb_data_url(&data)
        } else {
            None
        };
        if local_project.is_none() {
            let selection = Selection::from_image_bytes(name.to_owned(), data, thumb)?;
            let preview = selection.copy().cloned().and_then(ImagePreview::from_bytes);
            return Ok((selection, preview));
        }
        preview = ImagePreview::from_bytes(data.into());
        if let Some(path) = relative {
            Source::Image {
                path,
                size: Some(size),
                modified: Some(modified),
                thumb,
            }
        } else {
            Source::LocalImage {
                local_path: LocalPath::new(absolute)?,
                size,
                modified,
                thumb,
            }
        }
    } else if let Some(path) = relative {
        if info.is_dir() {
            Source::Folder { path }
        } else {
            checked_file(&canonical, &info)?;
            Source::File {
                path,
                size: Some(size),
                modified: Some(modified),
            }
        }
    } else if local_project.is_some() {
        if info.is_file() {
            checked_file(&canonical, &info)?;
        }
        Source::Local {
            local_path: LocalPath::new(absolute)?,
            size: info.is_file().then_some(size),
            modified,
        }
    } else {
        if info.is_dir() {
            return Err(Problem::Folder);
        }
        let data = read_copy(&canonical, &info, remaining)?;
        return Ok((Selection::from_bytes(name.to_owned(), data, false)?, None));
    };
    Ok((Selection { project, source }, preview))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, to_value};

    #[test]
    fn mixed_batch_keeps_all_selections_and_only_thumbnails_that_fit() {
        let image = Selection {
            project: None,
            source: Source::LocalImage {
                local_path: LocalPath::new("C:\\photos\\pic.png").unwrap(),
                size: 100,
                modified: 10,
                thumb: Some("data:image/png;base64,AAAA".into()),
            },
        };
        let copy =
            Selection::from_bytes("clip.bin".into(), vec![0; COPY_BYTES as usize - 24], false)
                .unwrap();
        let mut batch = [image.clone(), image.clone(), copy];
        Selection::fit_wire_thumbnails(&mut batch);
        assert_eq!(batch[0], image);
        let second = to_value(&batch[1]).unwrap();
        assert_eq!(second["localPath"], "C:\\photos\\pic.png");
        assert!(second.get("thumb").is_none());
        assert_eq!(batch[2].size(), COPY_BYTES - 24);
    }

    #[test]
    fn copies_have_only_a_basename_and_canonical_base64() {
        for (data, encoded) in [
            (b"".as_slice(), ""),
            (b"a", "YQ=="),
            (b"ab", "YWI="),
            (b"abc", "YWJj"),
            (b"abc\xfb\xff", "YWJj+/8="),
        ] {
            let item = Selection::from_bytes("note.txt".into(), data.to_vec(), false).unwrap();
            assert_eq!(
                to_value(item).unwrap(),
                json!({"kind": "copy", "name": "note.txt", "data": encoded})
            );
        }
        assert_eq!(
            Selection::from_bytes("fake.png".into(), b"text".to_vec(), true),
            Err(Problem::Image)
        );
        let picture =
            Selection::from_bytes("a.png".into(), b"\x89PNG\r\n\x1a\n".to_vec(), true).unwrap();
        assert!(picture.image());
        assert_eq!(to_value(picture).unwrap()["kind"], "picture");
    }

    #[test]
    fn remote_project_selections_omit_local_stat_and_block_unsafe_paths() {
        let remote_root = "kettu-host:0123456789abcdef0123456789abcdef:/srv/repo";
        let file =
            Selection::from_remote_project(remote_root, "src/app.ts".into(), false, false).unwrap();
        assert!(file.is_remote_project());
        assert_eq!(
            to_value(&file).unwrap(),
            json!({"kind": "file", "path": "src/app.ts"})
        );
        let img = Selection::from_remote_project(remote_root, "img/logo.png".into(), false, true)
            .unwrap();
        assert!(img.image());
        assert!(img.is_remote_project());
        assert_eq!(
            to_value(&img).unwrap(),
            json!({"kind": "image", "path": "img/logo.png"})
        );
        let dir = Selection::from_remote_project(remote_root, "docs".into(), true, false).unwrap();
        assert!(dir.folder());
        assert_eq!(
            to_value(&dir).unwrap(),
            json!({"kind": "folder", "path": "docs"})
        );
        assert_eq!(
            Selection::from_remote_project(remote_root, ".env".into(), false, false),
            Err(Problem::Restricted)
        );
        assert_eq!(
            Selection::from_remote_project(remote_root, "../escape.ts".into(), false, false),
            Err(Problem::Restricted)
        );
        assert_eq!(
            Selection::from_remote_project(remote_root, ".git/config".into(), false, false),
            Err(Problem::Restricted)
        );
        assert_eq!(
            check("other-project", 1, std::iter::once(&file)),
            Err(Problem::Project)
        );
        assert_eq!(check(remote_root, 1, std::iter::once(&file)), Ok(()));
    }

    #[test]
    fn project_selections_are_bound_to_their_original_root() {
        let item = Selection {
            project: Some("chosen".into()),
            source: Source::Folder {
                path: "src/notes".into(),
            },
        };
        assert!(item.folder());
        assert_eq!(item.name(), "notes");
        assert_eq!(item.location(), "src/notes");
        assert_eq!(
            to_value(&item).unwrap(),
            json!({"kind":"folder","path":"src/notes"})
        );
        assert_eq!(check("chosen", 1, std::iter::once(&item)), Ok(()));
        assert_eq!(
            check("another", 1, std::iter::once(&item)),
            Err(Problem::Project)
        );
        assert_eq!(
            check("chosen", ATTACHMENT_LIMIT + 1, std::iter::once(&item)),
            Err(Problem::Limit)
        );
    }

    #[test]
    fn combined_draft_limits_count_images_and_copies_but_not_disk_references() {
        let make_file = |size| Selection {
            project: Some("project".into()),
            source: Source::File {
                path: "file.bin".into(),
                size: Some(size),
                modified: Some(10),
            },
        };
        let big = make_file(MAX_BYTES + 1);
        let one = make_file(1);
        assert_eq!(check("project", 1, [&big].into_iter()), Ok(()));
        assert_eq!(check("project", 2, [&big, &one].into_iter()), Ok(()));
        let image = Selection {
            project: Some("project".into()),
            source: Source::Image {
                path: "photo.png".into(),
                size: Some(COPY_BYTES),
                modified: Some(10),
                thumb: None,
            },
        };
        assert_eq!(
            check("project", 6, [&image; 6].into_iter()),
            Err(Problem::Size)
        );
        let copy =
            Selection::from_bytes("note".into(), vec![0; COPY_BYTES as usize], false).unwrap();
        assert_eq!(check("project", 1, [&copy].into_iter()), Ok(()));
        assert_eq!(
            check("project", 2, [&copy, &copy].into_iter()),
            Err(Problem::CopySize)
        );
        let mut retained = Vec::new();
        remember_copies(&mut retained, std::slice::from_ref(&copy)).unwrap();
        let pending = copy.clone();
        drop(copy);
        assert_eq!(retained[0].strong_count(), 1);
        drop(pending);
        remember_copies(&mut retained, &[]).unwrap();
        assert!(retained.is_empty());
    }

    #[test]
    fn unsafe_names_are_blocked_before_opening_the_selection() {
        let max_path = "📁".repeat(2048);
        assert!(LocalPath::new(&max_path).is_ok());
        assert!(matches!(
            LocalPath::new(&format!("{max_path}x")),
            Err(Problem::Restricted)
        ));
        for name in [
            "..",
            "file:stream",
            "trailing.",
            "control\nname",
            ".env.local",
            ".AWS",
            ".ssh",
            ".git",
            "credentials.json",
            "private.pem",
            "Lpt1",
            "CON.txt",
            "x\u{202e}txt",
        ] {
            assert!(restricted(name), "{name:?}");
        }
        assert!(!restricted("项目 notes.txt"));
        assert!(!safe_path(Path::new("relative/file.txt")));
        #[cfg(windows)]
        for path in [
            r"\\server\share\file",
            r"\\.\pipe\name",
            r"C:\folder\..\file",
        ] {
            assert!(!safe_path(Path::new(path)));
        }
    }
}
