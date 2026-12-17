use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{ErrorKind, Read as _},
    path::{Component, Path, PathBuf},
};

pub(super) const MAX_INDEX_ENTRIES: usize = 4_000;
pub(super) const MAX_DIR_CHILDREN: usize = 500;
pub(super) const MAX_AUTO_DEPTH: usize = 5;
pub(super) const MAX_TEXT_PREVIEW_BYTES: u64 = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FsErrorKind {
    NotFound,
    PermissionDenied,
    NotADirectory,
    NotAFile,
    BoundaryEscape,
    RootChanged,
    InvalidPath,
    IoError,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ExternalLinkEntry {
    pub(super) path: String,
    pub(super) ignored: bool,
}

#[derive(Clone, Debug)]
pub(super) struct LocalFolderItem {
    pub(super) path: String,
    pub(super) ignored: bool,
    pub(super) loaded: bool,
}

#[derive(Clone, Debug)]
pub(super) struct LocalFileItem {
    pub(super) path: String,
    pub(super) ignored: bool,
}

#[derive(Clone, Debug)]
pub(super) struct LocalScanSnapshot {
    pub(super) canonical_root: PathBuf,
    pub(super) folders: Vec<LocalFolderItem>,
    pub(super) files: Vec<LocalFileItem>,
    pub(super) external_links: Vec<ExternalLinkEntry>,
    pub(super) truncated: bool,
}

#[derive(Clone, Debug)]
pub(super) struct LocalFolderSnapshot {
    pub(super) folders: Vec<LocalFolderItem>,
    pub(super) files: Vec<LocalFileItem>,
    pub(super) external_links: Vec<ExternalLinkEntry>,
    pub(super) truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LocalFilePreview {
    Text { size: u64, text: String },
    Binary { size: u64 },
    TooLarge { size: u64, limit: u64 },
    Failed(FsErrorKind),
}

pub(super) fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if (bytes as f64) < MB {
        format!("{:.1} KB", (bytes as f64) / KB)
    } else {
        format!("{:.1} MB", (bytes as f64) / MB)
    }
}

fn map_io_error(err: &std::io::Error) -> FsErrorKind {
    match err.kind() {
        ErrorKind::NotFound => FsErrorKind::NotFound,
        ErrorKind::PermissionDenied => FsErrorKind::PermissionDenied,
        _ => FsErrorKind::IoError,
    }
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

/// Both paths have been canonicalized. Subdirectories can be case-sensitive on Windows.
pub(super) fn is_within_root(canonical_root: &Path, canonical_candidate: &Path) -> bool {
    let mut root_comps = canonical_root.components();
    let mut cand_comps = canonical_candidate.components();
    loop {
        match root_comps.next() {
            None => return true,
            Some(rc) => match cand_comps.next() {
                None => return false,
                Some(cc) => {
                    if !components_eq(rc, cc) {
                        return false;
                    }
                }
            },
        }
    }
}

#[cfg(windows)]
fn components_eq(a: Component<'_>, b: Component<'_>) -> bool {
    use std::path::Prefix::{Disk, UNC, VerbatimDisk, VerbatimUNC};
    // The picker removes the verbatim prefix. canonicalize() adds it back.
    if let (Component::Prefix(left), Component::Prefix(right)) = (a, b) {
        return match (left.kind(), right.kind()) {
            (Disk(a) | VerbatimDisk(a), Disk(b) | VerbatimDisk(b)) => a.eq_ignore_ascii_case(&b),
            (UNC(s1, p1) | VerbatimUNC(s1, p1), UNC(s2, p2) | VerbatimUNC(s2, p2)) => {
                s1.eq_ignore_ascii_case(s2) && p1.eq_ignore_ascii_case(p2)
            }
            _ => left == right,
        };
    }
    a == b
}

#[cfg(not(windows))]
fn components_eq(a: Component<'_>, b: Component<'_>) -> bool {
    a.as_os_str() == b.as_os_str()
}

fn is_forbidden_git_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(".git")
}

fn is_heavy_or_ignored_dir(name: &str) -> bool {
    matches!(
        name,
        "node_modules"
            | "target"
            | "dist"
            | "out"
            | "build"
            | "coverage"
            | "__pycache__"
            | ".next"
            | ".turbo"
            | ".cache"
            | ".venv"
            | "venv"
            | ".idea"
            | ".DS_Store"
    )
}

fn is_ignored_file_name(name: &str) -> bool {
    matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini")
        || name.ends_with(".pyc")
        || name.ends_with(".swp")
}

/// Validates a project-relative `/` path and converts it into a safe child path under `root`.
fn resolve_relative_path(root: &Path, rel: &str) -> Result<PathBuf, FsErrorKind> {
    let trimmed = rel;
    if trimmed.is_empty() || trimmed.contains('\\') {
        return Err(FsErrorKind::InvalidPath);
    }
    let mut out = root.to_path_buf();
    for seg in trimmed.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || is_forbidden_git_name(seg)
            || cfg!(windows) && (seg.contains(':') || seg.ends_with(['.', ' ']))
        {
            return Err(FsErrorKind::InvalidPath);
        }
        let mut comp_iter = Path::new(seg).components();
        match (comp_iter.next(), comp_iter.next()) {
            (Some(Component::Normal(os)), None) => out.push(os),
            _ => return Err(FsErrorKind::InvalidPath),
        }
    }
    Ok(out)
}

struct DirChildrenRaw {
    folders: Vec<(String, String, PathBuf, bool)>,
    files: Vec<(String, bool)>,
    external_links: Vec<ExternalLinkEntry>,
    truncated: bool,
}

fn list_dir_entries(
    canonical_root: &Path,
    dir_path: &Path,
    rel_prefix: &str,
    parent_ignored: bool,
) -> Result<DirChildrenRaw, FsErrorKind> {
    let read_dir = fs::read_dir(dir_path).map_err(|e| map_io_error(&e))?;
    let mut raw_entries = Vec::new();
    let mut truncated = false;

    for item in read_dir {
        let entry = item.map_err(|error| map_io_error(&error))?;
        let raw_name = entry.file_name();
        let Some(name_str) = raw_name.to_str() else {
            truncated = true;
            continue;
        };
        if name_str.is_empty() || is_forbidden_git_name(name_str) {
            continue;
        }
        if raw_entries.len() >= MAX_DIR_CHILDREN {
            truncated = true;
            break;
        }
        raw_entries.push((name_str.to_string(), entry.path()));
    }

    raw_entries.sort_by_key(|a| a.0.to_ascii_lowercase());

    let mut folders = Vec::new();
    let mut files = Vec::new();
    let mut external_links = Vec::new();

    for (name, full_path) in raw_entries {
        let Ok(sym_meta) = fs::symlink_metadata(&full_path) else {
            truncated = true;
            continue;
        };
        let rel_path = if rel_prefix.is_empty() {
            name.clone()
        } else {
            format!("{rel_prefix}/{name}")
        };

        if is_symlink_or_reparse(&sym_meta) {
            let ignored = parent_ignored || is_heavy_or_ignored_dir(&name);
            match fs::canonicalize(&full_path) {
                Ok(target) if is_within_root(canonical_root, &target) => {
                    if target.is_file() {
                        files.push((rel_path, ignored || is_ignored_file_name(&name)));
                    } else {
                        // Never recurse into internal directory symlinks/junctions to prevent cycles.
                        external_links.push(ExternalLinkEntry {
                            path: rel_path,
                            ignored,
                        });
                    }
                }
                _ => {
                    external_links.push(ExternalLinkEntry {
                        path: rel_path,
                        ignored,
                    });
                }
            }
            continue;
        }

        if sym_meta.is_dir() {
            let ignored = parent_ignored || is_heavy_or_ignored_dir(&name);
            folders.push((name, rel_path, full_path, ignored));
        } else if sym_meta.is_file() {
            let ignored = parent_ignored || is_ignored_file_name(&name);
            files.push((rel_path, ignored));
        }
    }

    Ok(DirChildrenRaw {
        folders,
        files,
        external_links,
        truncated,
    })
}

fn check_selected_root(selected: &Path, current: &Path) -> Result<(), FsErrorKind> {
    if selected.components().count() != current.components().count()
        || !is_within_root(selected, current)
    {
        return Err(FsErrorKind::RootChanged);
    }
    Ok(())
}

/// The folder picker resolves user-selected links before registration. A refresh
/// must keep that original boundary, including after a failed scan and retry.
pub(super) fn scan_project_root(root: &Path) -> Result<LocalScanSnapshot, FsErrorKind> {
    let canonical_root = fs::canonicalize(root).map_err(|e| map_io_error(&e))?;
    check_selected_root(root, &canonical_root)?;
    if !fs::metadata(&canonical_root)
        .map_err(|e| map_io_error(&e))?
        .is_dir()
    {
        return Err(FsErrorKind::NotADirectory);
    }

    let mut folders: Vec<LocalFolderItem> = Vec::new();
    let mut files: Vec<LocalFileItem> = Vec::new();
    let mut external_links: Vec<ExternalLinkEntry> = Vec::new();
    let mut truncated = false;

    let mut queue: VecDeque<(PathBuf, String, usize, bool)> = VecDeque::new();
    queue.push_back((canonical_root.clone(), String::new(), 0, false));

    while let Some((dir_path, rel_prefix, depth, dir_ignored)) = queue.pop_front() {
        let listing = if depth == 0 {
            list_dir_entries(&canonical_root, &dir_path, &rel_prefix, dir_ignored)?
        } else {
            match list_dir_entries(&canonical_root, &dir_path, &rel_prefix, dir_ignored) {
                Ok(l) => l,
                Err(_) => {
                    // Leave the folder expandable so a direct retry reports
                    // the error instead of showing an empty directory.
                    if let Some(folder) = folders.iter_mut().find(|f| f.path == rel_prefix) {
                        folder.loaded = false;
                    }
                    truncated = true;
                    continue;
                }
            }
        };

        if listing.truncated {
            truncated = true;
        }

        for link in listing.external_links {
            if folders.len() + files.len() + external_links.len() >= MAX_INDEX_ENTRIES {
                truncated = true;
                break;
            }
            external_links.push(link);
        }

        for (file_rel, file_ignored) in listing.files {
            if folders.len() + files.len() + external_links.len() >= MAX_INDEX_ENTRIES {
                truncated = true;
                break;
            }
            files.push(LocalFileItem {
                path: file_rel,
                ignored: file_ignored,
            });
        }

        for (_name, folder_rel, folder_full, folder_ignored) in listing.folders {
            if folders.len() + files.len() + external_links.len() >= MAX_INDEX_ENTRIES {
                truncated = true;
                break;
            }
            let next_depth = depth + 1;
            let should_auto_descend = !folder_ignored && next_depth < MAX_AUTO_DEPTH;
            let idx = folders.len();
            folders.push(LocalFolderItem {
                path: folder_rel.clone(),
                ignored: folder_ignored,
                loaded: false,
            });
            if should_auto_descend {
                folders[idx].loaded = true;
                queue.push_back((folder_full, folder_rel, next_depth, folder_ignored));
            }
        }

        if truncated && folders.len() + files.len() + external_links.len() >= MAX_INDEX_ENTRIES {
            // Mark any queued but unvisited directories as unloaded so clicking them loads on demand.
            let unvisited: Vec<String> = queue.into_iter().map(|(_, rel, _, _)| rel).collect();
            for item in &mut folders {
                if unvisited.iter().any(|u| u == &item.path) {
                    item.loaded = false;
                }
            }
            break;
        }
    }

    Ok(LocalScanSnapshot {
        canonical_root,
        folders,
        files,
        external_links,
        truncated,
    })
}

/// Bounded read-only listing of a single subfolder when the user explicitly expands an unloaded folder.
pub(super) fn scan_single_folder(
    canonical_root: &Path,
    rel_folder: &str,
) -> Result<LocalFolderSnapshot, FsErrorKind> {
    let candidate = resolve_relative_path(canonical_root, rel_folder)?;
    let sym_meta = fs::symlink_metadata(&candidate).map_err(|e| map_io_error(&e))?;
    if is_symlink_or_reparse(&sym_meta) {
        return Err(FsErrorKind::BoundaryEscape);
    }
    if !sym_meta.is_dir() {
        return Err(FsErrorKind::NotADirectory);
    }
    let canonical_dir = fs::canonicalize(&candidate).map_err(|e| map_io_error(&e))?;
    if !is_within_root(canonical_root, &canonical_dir) {
        return Err(FsErrorKind::BoundaryEscape);
    }

    let parent_ignored = rel_folder.split('/').any(is_heavy_or_ignored_dir);
    let listing = list_dir_entries(canonical_root, &canonical_dir, rel_folder, parent_ignored)?;

    let folders = listing
        .folders
        .into_iter()
        .map(|(_, rel_path, _, ignored)| LocalFolderItem {
            path: rel_path,
            ignored,
            loaded: false,
        })
        .collect();
    let files = listing
        .files
        .into_iter()
        .map(|(rel_path, ignored)| LocalFileItem {
            path: rel_path,
            ignored,
        })
        .collect();

    Ok(LocalFolderSnapshot {
        folders,
        files,
        external_links: listing.external_links,
        truncated: listing.truncated,
    })
}

/// Strictly bounded read-only file preview invoked ONLY when the user explicitly clicks a file.
pub(super) fn read_file_preview(canonical_root: &Path, rel_path: &str) -> LocalFilePreview {
    let candidate = match resolve_relative_path(canonical_root, rel_path) {
        Ok(p) => p,
        Err(kind) => return LocalFilePreview::Failed(kind),
    };

    if let Err(err) = fs::symlink_metadata(&candidate) {
        return LocalFilePreview::Failed(map_io_error(&err));
    }

    let canonical_file = match fs::canonicalize(&candidate) {
        Ok(p) => p,
        Err(err) => return LocalFilePreview::Failed(map_io_error(&err)),
    };

    if !is_within_root(canonical_root, &canonical_file)
        || canonical_file
            .components()
            .skip(canonical_root.components().count())
            .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
    {
        return LocalFilePreview::Failed(FsErrorKind::BoundaryEscape);
    }

    let meta = match fs::metadata(&canonical_file) {
        Ok(m) => m,
        Err(err) => return LocalFilePreview::Failed(map_io_error(&err)),
    };

    if !meta.is_file() {
        return LocalFilePreview::Failed(FsErrorKind::NotAFile);
    }

    let declared_size = meta.len();
    if declared_size > MAX_TEXT_PREVIEW_BYTES {
        return LocalFilePreview::TooLarge {
            size: declared_size,
            limit: MAX_TEXT_PREVIEW_BYTES,
        };
    }

    let file = match File::open(&canonical_file) {
        Ok(f) => f,
        Err(err) => return LocalFilePreview::Failed(map_io_error(&err)),
    };

    let cap = (MAX_TEXT_PREVIEW_BYTES as usize) + 1;
    let mut buf = Vec::with_capacity((declared_size as usize).min(cap));
    if let Err(err) = file.take(MAX_TEXT_PREVIEW_BYTES + 1).read_to_end(&mut buf) {
        return LocalFilePreview::Failed(map_io_error(&err));
    }

    let actual_size = buf.len() as u64;
    if actual_size > MAX_TEXT_PREVIEW_BYTES {
        return LocalFilePreview::TooLarge {
            size: actual_size,
            limit: MAX_TEXT_PREVIEW_BYTES,
        };
    }

    let sample_end = buf.len().min(8192);
    if buf[..sample_end].contains(&0) {
        return LocalFilePreview::Binary { size: actual_size };
    }

    match String::from_utf8(buf) {
        Ok(text) => LocalFilePreview::Text {
            size: actual_size,
            text,
        },
        Err(_) => LocalFilePreview::Binary { size: actual_size },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_root_is_exact_even_when_the_new_target_is_a_descendant() {
        let selected = Path::new("workspace/project");
        assert_eq!(check_selected_root(selected, selected), Ok(()));
        for target in [
            "workspace/other",
            "workspace/project/nested",
            "workspace/Project",
        ] {
            assert_eq!(
                check_selected_root(selected, Path::new(target)),
                Err(FsErrorKind::RootChanged)
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn picker_and_verbatim_drive_or_unc_roots_match() {
        for (picked, resolved) in [
            (r"c:\Users\demo", r"\\?\C:\Users\demo"),
            (r"\\server\share\repo", r"\\?\UNC\SERVER\share\repo"),
        ] {
            assert_eq!(
                check_selected_root(Path::new(picked), Path::new(resolved)),
                Ok(())
            );
        }
        assert_eq!(
            check_selected_root(Path::new(r"C:\demo"), Path::new(r"\\?\D:\demo")),
            Err(FsErrorKind::RootChanged)
        );
    }

    #[test]
    fn refreshing_a_redirected_project_requires_a_new_folder_selection() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let replacement = dir.path().join("other");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&replacement).unwrap();
        let selected = fs::canonicalize(&project).unwrap();
        let original = scan_project_root(&selected).unwrap();
        fs::remove_dir(&project).unwrap();
        if !create_test_dir_link(&replacement, &project) {
            // Creating links requires a privilege on some Windows systems.
            assert_eq!(
                check_selected_root(&selected, &fs::canonicalize(&replacement).unwrap()),
                Err(FsErrorKind::RootChanged)
            );
            return;
        }
        for _ in 0..2 {
            assert_eq!(
                scan_project_root(&original.canonical_root).unwrap_err(),
                FsErrorKind::RootChanged
            );
        }
        // An explicit selection resolves the link in the picker before registration.
        let selected_again = fs::canonicalize(&project).unwrap();
        assert_eq!(
            scan_project_root(&selected_again).unwrap().canonical_root,
            fs::canonicalize(&replacement).unwrap()
        );
    }

    #[test]
    fn scans_tree_without_git_or_heavy_dir_recursion_and_lazy_loads_subfolder() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join(".git/objects")).unwrap();
        fs::write(tmp.path().join(".git/config"), "[core]\n").unwrap();
        fs::create_dir_all(tmp.path().join("node_modules/pkg")).unwrap();
        fs::write(
            tmp.path().join("node_modules/pkg/index.js"),
            "module.exports = 1\n",
        )
        .unwrap();
        fs::create_dir_all(tmp.path().join("src/nested")).unwrap();
        fs::write(tmp.path().join("src/nested/mod.rs"), "pub fn ok() {}\n").unwrap();
        fs::write(tmp.path().join("README.md"), "# Test\n").unwrap();

        let snap = scan_project_root(&fs::canonicalize(tmp.path()).unwrap()).expect("scan root");

        // .git must never be listed or traversed.
        assert!(!snap.folders.iter().any(|f| f.path.contains(".git")));
        assert!(!snap.files.iter().any(|f| f.path.contains(".git")));
        assert_eq!(
            scan_single_folder(&snap.canonical_root, ".git").unwrap_err(),
            FsErrorKind::InvalidPath
        );

        // node_modules is listed as ignored and unloaded; its children were not traversed.
        let nm = snap
            .folders
            .iter()
            .find(|f| f.path == "node_modules")
            .expect("node_modules entry");
        assert!(nm.ignored);
        assert!(!nm.loaded);
        assert!(
            !snap
                .files
                .iter()
                .any(|f| f.path.starts_with("node_modules/"))
        );

        // Explicit lazy expansion loads direct children of node_modules on demand.
        let lazy = scan_single_folder(&snap.canonical_root, "node_modules").expect("lazy folder");
        assert!(lazy.folders.iter().any(|f| f.path == "node_modules/pkg"));

        // Regular project files are indexed without reading contents.
        assert!(
            snap.files
                .iter()
                .any(|f| f.path == "README.md" && !f.ignored)
        );
        assert!(
            snap.files
                .iter()
                .any(|f| f.path == "src/nested/mod.rs" && !f.ignored)
        );
    }

    #[test]
    fn reads_small_utf8_and_handles_binary_large_missing_and_traversal() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("src")).unwrap();
        fs::write(tmp.path().join("src/hello.ts"), "export const x = 42\n").unwrap();
        fs::write(
            tmp.path().join("src/bin.dat"),
            [0x89, b'P', b'N', b'G', 0x00, 0x01],
        )
        .unwrap();
        fs::write(
            tmp.path().join("src/huge.txt"),
            vec![b'a'; (MAX_TEXT_PREVIEW_BYTES as usize) + 64],
        )
        .unwrap();

        let snap = scan_project_root(&fs::canonicalize(tmp.path()).unwrap()).expect("scan root");

        assert_eq!(
            read_file_preview(&snap.canonical_root, "src/hello.ts"),
            LocalFilePreview::Text {
                size: 20,
                text: "export const x = 42\n".to_string(),
            }
        );
        assert_eq!(
            read_file_preview(&snap.canonical_root, "src/bin.dat"),
            LocalFilePreview::Binary { size: 6 }
        );
        assert_eq!(
            read_file_preview(&snap.canonical_root, "src/huge.txt"),
            LocalFilePreview::TooLarge {
                size: MAX_TEXT_PREVIEW_BYTES + 64,
                limit: MAX_TEXT_PREVIEW_BYTES,
            }
        );
        assert_eq!(
            read_file_preview(&snap.canonical_root, "src/missing.ts"),
            LocalFilePreview::Failed(FsErrorKind::NotFound)
        );
        assert_eq!(
            read_file_preview(&snap.canonical_root, "../outside.txt"),
            LocalFilePreview::Failed(FsErrorKind::InvalidPath)
        );
    }

    #[test]
    fn enforces_directory_children_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let sub = tmp.path().join("many");
        fs::create_dir_all(&sub).unwrap();
        for idx in 0..(MAX_DIR_CHILDREN + 12) {
            fs::write(sub.join(format!("f_{idx:04}.txt")), "x").unwrap();
        }
        let canonical = fs::canonicalize(tmp.path()).unwrap();
        let folder_snap = scan_single_folder(&canonical, "many").expect("capped folder");
        assert!(folder_snap.truncated);
        assert_eq!(folder_snap.files.len(), MAX_DIR_CHILDREN);
    }

    #[test]
    fn blocks_escaping_symlinks_and_reparse_junctions() {
        let root_dir = tempfile::tempdir().unwrap();
        let outside_dir = tempfile::tempdir().unwrap();
        fs::write(outside_dir.path().join("secret.txt"), "top-secret").unwrap();
        fs::write(root_dir.path().join("safe.txt"), "ok").unwrap();

        let link_dir = root_dir.path().join("escape_dir");
        let created = create_test_dir_link(outside_dir.path(), &link_dir);
        if !created {
            // Even when OS policy blocks link creation, verify is_within_root rejects sibling paths.
            let canon_root = fs::canonicalize(root_dir.path()).unwrap();
            let canon_out = fs::canonicalize(outside_dir.path()).unwrap();
            assert!(!is_within_root(&canon_root, &canon_out));
            return;
        }

        let snap = scan_project_root(&fs::canonicalize(root_dir.path()).unwrap())
            .expect("scan with external link");
        assert!(snap.external_links.iter().any(|l| l.path == "escape_dir"));
        assert!(!snap.files.iter().any(|f| f.path.contains("secret.txt")));
        assert_eq!(
            scan_single_folder(&snap.canonical_root, "escape_dir").unwrap_err(),
            FsErrorKind::BoundaryEscape
        );
        assert_eq!(
            read_file_preview(&snap.canonical_root, "escape_dir/secret.txt"),
            LocalFilePreview::Failed(FsErrorKind::BoundaryEscape)
        );
    }

    #[cfg(unix)]
    fn create_test_dir_link(target: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn create_test_dir_link(target: &Path, link: &Path) -> bool {
        std::os::windows::fs::symlink_dir(target, link).is_ok()
    }
}
