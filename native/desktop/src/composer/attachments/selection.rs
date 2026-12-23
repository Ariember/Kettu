//! Only explicit native selections reach this module. Project entries keep
//! their relative path. External files and pasted images are bounded copies.
use super::super::{ATTACHMENT_LIMIT, normalize_canonical_path, same_canonical_path};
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Source {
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(in crate::composer) struct Selection {
    // Never let changing a draft's project retarget an existing selection.
    #[serde(skip)]
    project: Option<String>,
    #[serde(flatten)]
    source: Source,
}

impl Selection {
    pub(in crate::composer) fn folder(&self) -> bool {
        matches!(self.source, Source::Folder { .. })
    }

    pub(in crate::composer) fn image(&self) -> bool {
        matches!(self.source, Source::Image { .. } | Source::Picture { .. })
    }

    pub(in crate::composer) fn location(&self) -> &str {
        match &self.source {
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

    pub(super) fn size(&self) -> u64 {
        match &self.source {
            Source::Image { size, .. } | Source::File { size, .. } => size.unwrap_or(0),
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
fn verify_copy_handle(file: &fs::File, path: &Path) -> Result<(), Problem> {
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

fn read_copy(path: &Path, before: &Metadata, remaining: u64) -> Result<Vec<u8>, Problem> {
    if before.len() > remaining {
        return Err(Problem::CopySize);
    }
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
    verify_copy_handle(&file, path)?;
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
    let mut data = Vec::with_capacity(info.len() as usize);
    (&file).take(info.len() + 1).read_to_end(&mut data)?;
    if data.len() as u64 != info.len() || file.metadata()?.modified()? != info.modified()? {
        return Err(Problem::Unavailable);
    }
    Ok(data)
}

pub(super) fn selected(path: PathBuf, project: &str, remaining: u64) -> Result<Selection, Problem> {
    if !safe_path(&path) {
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
    let info = fs::symlink_metadata(&path)?;
    if linked(&info) || (!info.is_file() && !info.is_dir()) {
        return Err(Problem::Restricted);
    }
    let canonical = normalize_canonical_path(fs::canonicalize(&path)?);
    if !same_canonical_path(&path, &canonical) || !safe_path(&canonical) {
        return Err(Problem::Restricted);
    }
    let absolute = canonical.to_str().ok_or(Problem::Restricted)?;
    let name = canonical
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(Problem::Restricted)?;
    let image = matches!(
        canonical
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp")
    );
    let relative = (!project.is_empty())
        .then(|| files_live::relative_path(project, absolute))
        .flatten();
    let Some(path) = relative else {
        if info.is_dir() {
            return Err(Problem::Folder);
        }
        if !project.is_empty() && canonical.starts_with(project) {
            return Err(Problem::Restricted);
        }
        if image {
            // Read up to MAX_BYTES so oversized external images can be downscaled to fit
            // IMAGE_SIDE (2000px) and `remaining` (<= 3.75 MiB), matching upstream `prepareImage`.
            let data = read_copy(&canonical, &info, MAX_BYTES)?;
            if !model_image(&data) {
                return Err(Problem::Image);
            }
            let needs_scale = data.len() as u64 > remaining
                || super::preview::parse_image_dimensions(&data).is_some_and(|(w, h)| {
                    w > super::host_sync::IMAGE_SIDE || h > super::host_sync::IMAGE_SIDE
                });
            if needs_scale
                && let Some(scaled) =
                    super::host_sync::scale_image_for_attachment(&data, remaining as usize)
            {
                let renamed = Selection::replace_filename_ext(name, scaled.extension);
                return Selection::from_image_bytes(renamed, scaled.bytes, scaled.thumb_data_url);
            }
            if data.len() as u64 > remaining {
                return Err(Problem::CopySize);
            }
            let thumb = super::host_sync::build_image_thumb_data_url(&data);
            return Selection::from_image_bytes(name.to_owned(), data, thumb);
        }
        let data = read_copy(&canonical, &info, remaining)?;
        return Selection::from_bytes(name.to_owned(), data, false);
    };
    let source = if info.is_dir() {
        Source::Folder { path }
    } else {
        let size = info.len();
        if size > MAX_BYTES {
            return Err(Problem::Size);
        }
        let modified = info
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Problem::Unavailable)?
            .as_millis() as i64;
        if image {
            // Downscale oversized in-project static images (> 2000px or > remaining) into a
            // bounded picture copy so 4K/HiDPI project screenshots do not fail CopySize.
            let should_probe_scale = size > remaining
                || super::preview::ImagePreview::from_path(&canonical, COPY_BYTES)
                    .and_then(|p| p.dimensions())
                    .is_some_and(|(w, h)| {
                        w > super::host_sync::IMAGE_SIDE || h > super::host_sync::IMAGE_SIDE
                    });
            if should_probe_scale {
                let data = read_copy(&canonical, &info, MAX_BYTES)?;
                if model_image(&data)
                    && let Some(scaled) =
                        super::host_sync::scale_image_for_attachment(&data, remaining as usize)
                {
                    let renamed = Selection::replace_filename_ext(name, scaled.extension);
                    return Selection::from_image_bytes(
                        renamed,
                        scaled.bytes,
                        scaled.thumb_data_url,
                    );
                }
            }
            Source::Image {
                path,
                size: Some(size),
                modified: Some(modified),
                thumb: None,
            }
        } else {
            Source::File {
                path,
                size: Some(size),
                modified: Some(modified),
            }
        }
    };
    Ok(Selection {
        project: Some(project.to_owned()),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, to_value};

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
    fn copy_and_project_limits_apply_to_the_combined_draft() {
        let make_file = |size| Selection {
            project: Some("project".into()),
            source: Source::File {
                path: "file.bin".into(),
                size: Some(size),
                modified: Some(10),
            },
        };
        let big = make_file(MAX_BYTES);
        let one = make_file(1);
        assert_eq!(check("project", 1, [&big].into_iter()), Ok(()));
        assert_eq!(
            check("project", 2, [&big, &one].into_iter()),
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
