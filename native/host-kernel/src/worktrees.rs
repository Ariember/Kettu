//! Native host-kernel operations for Git worktrees:
//! - `.git` pointer, worktree integrity, ownership/safety verification, and porcelain parsing
//! - `.worktreeinclude` and local-file initialization copying with realpath containment checks
//! - multi-repository task-folder sharing, extra-file counting, and safe container cleanup
//! - managed setup command execution on Tokio with streaming output and process-tree cleanup

mod copy;
mod git_exec;
mod layout;
mod ops;
mod rollback;
mod saved_commits;
mod setup;
mod stale_entries;
mod task_folder;
mod turns;
mod verify;

pub use ops::{NativeWorktreeOp, WorktreeHostCall, start_worktree_op};
pub use setup::{
    NativeWorktreeSetup, WorktreeSetupOutput, WorktreeSetupRequest, spawn_worktree_setup,
};

use crate::host_paths::{
    is_absolute_for_platform, path_key, resolve_path, strip_windows_prefix, within_key,
};
use serde_json::Value;

/// Dispatches `worktrees.*` operations invoked through `HostTask::run_task`.
pub fn run(method: &str, input: Value) -> Result<Value, String> {
    match method {
        "worktrees.verifyDotGit"
        | "worktrees.readDotGitPointer"
        | "worktrees.isIntact"
        | "worktrees.isSafeLeftoverDir"
        | "worktrees.parseWorktreeList"
        | "worktrees.countStatusEntries"
        | "worktrees.probeExplicitRepo"
        | "worktrees.prepareAddTarget"
        | "worktrees.ensureRoot"
        | "worktrees.pathState" => verify::run(method, input),
        "worktrees.planCopyLocalFiles" | "worktrees.applyCopyLocalFiles" => {
            copy::run(method, input)
        }
        "worktrees.sharePlainEntries"
        | "worktrees.countContainerExtraFiles"
        | "worktrees.removeContainerSafely" => task_folder::run(method, input),
        _ => Err(format!("unsupported worktrees operation: {method}")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlatformKind {
    Win32,
    Darwin,
    Linux,
}

impl PlatformKind {
    pub(crate) fn parse(platform: &str) -> Result<Self, String> {
        match platform {
            "win32" => Ok(Self::Win32),
            "darwin" => Ok(Self::Darwin),
            "linux" => Ok(Self::Linux),
            other => Err(format!("unsupported worktrees platform: {other}")),
        }
    }

    pub(crate) fn is_windows(self) -> bool {
        matches!(self, Self::Win32)
    }

    pub(crate) fn is_case_insensitive_fs(self) -> bool {
        matches!(self, Self::Win32 | Self::Darwin)
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Win32 => "win32",
            Self::Darwin => "darwin",
            Self::Linux => "linux",
        }
    }
}

pub(crate) fn validate_platform(platform: &str) -> Result<bool, String> {
    PlatformKind::parse(platform).map(PlatformKind::is_windows)
}

pub(crate) fn same_path(a: &str, b: &str, is_windows: bool) -> bool {
    path_key(a, is_windows) == path_key(b, is_windows)
}

/// Matches `insideRoot(root, target, platform)` in `src/agent-host/worktrees/names.ts`:
/// strictly inside `root` for canonical paths.
pub(crate) fn inside_root(root: &str, target: &str, is_windows: bool) -> bool {
    let base = path_key(root, is_windows);
    let key = path_key(target, is_windows);
    key != base && within_key(&base, &key, is_windows)
}

/// Splits a normalized path into `(root_prefix, segments)` matching Node's `path.parse().root`.
pub(crate) fn split_root_and_segments(value: &str, is_windows: bool) -> (&str, Vec<&str>) {
    let root_len = if !is_windows {
        usize::from(value.starts_with('/'))
    } else {
        let bytes = value.as_bytes();
        let len = bytes.len();
        let is_sep = |b: u8| b == b'\\' || b == b'/';
        if len >= 2 && is_sep(bytes[0]) && is_sep(bytes[1]) {
            let mut i = 2;
            while i < len && !is_sep(bytes[i]) {
                i += 1;
            }
            if i == 2 {
                1
            } else {
                let host_end = i;
                while i < len && is_sep(bytes[i]) {
                    i += 1;
                }
                if i == host_end || i == len {
                    if host_end < len {
                        host_end + 1
                    } else {
                        host_end
                    }
                } else {
                    while i < len && !is_sep(bytes[i]) {
                        i += 1;
                    }
                    if i < len && is_sep(bytes[i]) {
                        i + 1
                    } else {
                        i
                    }
                }
            }
        } else if len >= 1 && is_sep(bytes[0]) {
            1
        } else if len >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            if len >= 3 && is_sep(bytes[2]) { 3 } else { 2 }
        } else {
            0
        }
    };
    let (root, rest) = value.split_at(root_len);
    let segments = rest
        .split(|c| c == '/' || (is_windows && c == '\\'))
        .filter(|seg| !seg.is_empty())
        .collect();
    (root, segments)
}

/// Trims trailing path separators while preserving the root prefix.
pub(crate) fn trim_trailing_seps(value: &str, is_windows: bool) -> String {
    let (root, _) = split_root_and_segments(value, is_windows);
    let root_len = root.len();
    let bytes = value.as_bytes();
    let mut end = bytes.len();
    while end > root_len && (bytes[end - 1] == b'/' || (is_windows && bytes[end - 1] == b'\\')) {
        end -= 1;
    }
    value[..end].to_string()
}

/// Matches Node's `path.win32.relative(from, to)` / `path.posix.relative(from, to)`.
pub(crate) fn relative_path(from: &str, to: &str, is_windows: bool) -> String {
    let from_norm = resolve_path(from, "", is_windows);
    let to_norm = resolve_path(to, "", is_windows);
    if same_path(&from_norm, &to_norm, is_windows) {
        return String::new();
    }
    let (from_root, from_segs) = split_root_and_segments(&from_norm, is_windows);
    let (to_root, to_segs) = split_root_and_segments(&to_norm, is_windows);
    let roots_match = if is_windows {
        from_root.to_lowercase() == to_root.to_lowercase()
    } else {
        from_root == to_root
    };
    if !roots_match {
        return to_norm;
    }
    let mut common = 0usize;
    let min_len = from_segs.len().min(to_segs.len());
    while common < min_len {
        let eq = if is_windows {
            from_segs[common].to_lowercase() == to_segs[common].to_lowercase()
        } else {
            from_segs[common] == to_segs[common]
        };
        if !eq {
            break;
        }
        common += 1;
    }
    let sep = if is_windows { "\\" } else { "/" };
    let mut parts: Vec<&str> =
        Vec::with_capacity((from_segs.len() - common) + (to_segs.len() - common));
    parts.resize(from_segs.len() - common, "..");
    parts.extend_from_slice(&to_segs[common..]);
    parts.join(sep)
}

/// Matches `folderName(value, platform)` in `src/agent-host/paths.ts`:
/// `path.basename(value) || path.parse(value).root.replace(/[\\/]+$/, '') || value`.
pub(crate) fn folder_name(value: &str, is_windows: bool) -> String {
    let (root, segments) = split_root_and_segments(value, is_windows);
    if let Some(last) = segments.last() {
        return (*last).to_owned();
    }
    let trimmed_root = root.trim_end_matches(['\\', '/']);
    if !trimmed_root.is_empty() {
        return trimmed_root.to_owned();
    }
    value.to_owned()
}

/// Returns relative path components of `target` strictly inside `root` by comparing normalized
/// path components (never byte offsets), rejecting `..` and `.` segments.
pub(crate) fn relative_segments_inside(
    root: &str,
    target: &str,
    is_windows: bool,
) -> Option<Vec<String>> {
    let clean_root = if is_windows {
        strip_windows_prefix(root)
    } else {
        root.to_owned()
    };
    let clean_target = if is_windows {
        strip_windows_prefix(target)
    } else {
        target.to_owned()
    };
    if !is_absolute_for_platform(&clean_root, is_windows)
        || !is_absolute_for_platform(&clean_target, is_windows)
    {
        return None;
    }
    let norm_root = resolve_path(&clean_root, "", is_windows);
    let norm_target = resolve_path(&clean_target, "", is_windows);
    let base_key = path_key(&norm_root, is_windows);
    let target_key = path_key(&norm_target, is_windows);
    if target_key == base_key || !within_key(&base_key, &target_key, is_windows) {
        return None;
    }

    let (root_prefix, root_segs) = split_root_and_segments(&norm_root, is_windows);
    let (target_prefix, target_segs) = split_root_and_segments(&norm_target, is_windows);
    let root_matches = if is_windows {
        root_prefix.to_lowercase() == target_prefix.to_lowercase()
    } else {
        root_prefix == target_prefix
    };
    if !root_matches || target_segs.len() <= root_segs.len() {
        return None;
    }
    for (r, t) in root_segs.iter().zip(target_segs.iter()) {
        let seg_matches = if is_windows {
            r.to_lowercase() == t.to_lowercase()
        } else {
            r == t
        };
        if !seg_matches {
            return None;
        }
    }

    let mut rel = Vec::with_capacity(target_segs.len() - root_segs.len());
    for seg in &target_segs[root_segs.len()..] {
        if seg.is_empty() || *seg == "." || *seg == ".." {
            return None;
        }
        rel.push((*seg).to_owned());
    }
    (!rel.is_empty()).then_some(rel)
}

/// True when `path` (with already-fetched `symlink_metadata`) is a symlink or a Windows
/// directory junction (`IO_REPARSE_TAG_MOUNT_POINT` or `IO_REPARSE_TAG_SYMLINK`).
pub(crate) fn is_symlink_or_junction(path: &std::path::Path, meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FindClose, FindFirstFileW, WIN32_FIND_DATAW,
        };
        const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
        const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) == 0 {
            return false;
        }
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        // Strip trailing path separators so FindFirstFileW queries the link entry itself.
        while wide.len() > 1
            && (wide.last() == Some(&(b'\\' as u16)) || wide.last() == Some(&(b'/' as u16)))
        {
            if wide.len() == 3 && wide[1] == b':' as u16 {
                break;
            }
            wide.pop();
        }
        wide.push(0);
        let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
        let handle = unsafe { FindFirstFileW(wide.as_ptr(), &mut data) };
        if handle == INVALID_HANDLE_VALUE {
            // Fail closed on reparse points we cannot inspect so we never traverse into them.
            return true;
        }
        unsafe {
            FindClose(handle);
        }
        matches!(
            data.dwReserved0,
            IO_REPARSE_TAG_MOUNT_POINT | IO_REPARSE_TAG_SYMLINK
        )
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Removes a symlink or Windows directory junction without affecting its target.
pub(crate) fn unlink_link_entry(
    path: &std::path::Path,
    meta: &std::fs::Metadata,
) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
        if (meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY) != 0 {
            return std::fs::remove_dir(path);
        }
        std::fs::remove_file(path)
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        std::fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_name_matches_paths_ts_for_regular_and_root_paths() {
        assert_eq!(folder_name("/work/app", false), "app");
        assert_eq!(folder_name("/work/app/", false), "app");
        assert_eq!(folder_name("/", false), "/");
        assert_eq!(folder_name("C:\\Work\\App", true), "App");
        assert_eq!(folder_name("C:\\Work\\App\\", true), "App");
        assert_eq!(folder_name("C:\\", true), "C:");
        assert_eq!(folder_name("\\\\server\\share\\app", true), "app");
        assert_eq!(
            folder_name("\\\\server\\share\\", true),
            "\\\\server\\share"
        );
    }

    #[test]
    fn relative_segments_inside_extracts_by_normalized_components() {
        assert_eq!(
            relative_segments_inside("/work/ws", "/work/ws/a/b.txt", false),
            Some(vec!["a".to_string(), "b.txt".to_string()])
        );
        assert_eq!(
            relative_segments_inside("/work/ws", "/work/ws/../outside/b.txt", false),
            None
        );
        assert_eq!(
            relative_segments_inside("C:\\Work\\WS", "c:/work/ws/sub/file.txt", true),
            Some(vec!["sub".to_string(), "file.txt".to_string()])
        );
        // Mixed-case Unicode where UTF-8 byte lengths can differ under lowercasing.
        assert_eq!(
            relative_segments_inside("C:\\\u{0130}\\ws", "c:\\i\u{0307}\\ws\\a.txt", true),
            Some(vec!["a.txt".to_string()])
        );
        assert_eq!(
            relative_segments_inside("C:\\Work\\WS", "C:\\Work\\WS-evil\\a.txt", true),
            None
        );
        assert_eq!(
            relative_segments_inside("C:\\", "c:\\sub\\a.txt", true),
            Some(vec!["sub".to_string(), "a.txt".to_string()])
        );
    }
}
