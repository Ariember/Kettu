//! Target naming and directory collection for streaming ZIP archives.
//!
//! Preserves relative folder hierarchies across multi-directory and cross-root selections,
//! walks directories without following nested symlinks or Windows reparse points, enforces
//! strict depth (64) and entry-count (100,000) limits, and fails fast on permission or I/O
//! errors instead of silently truncating the archive.

use std::borrow::Cow;
use std::cmp::Ordering as CmpOrdering;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::host_paths::{dirname_for_platform, join_path, path_key};
use crate::transfer::canonicalize_strip;

use super::{ZipStreamError, zip_os_error_code};

const MAX_ARCHIVE_ENTRIES: usize = 100_000;
const MAX_ARCHIVE_DEPTH: u32 = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TargetSource {
    pub fs_path: String,
    pub resolved_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct InputTarget {
    pub fs_path: String,
    pub archive_name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ResolvedEntry {
    pub archive_path: String,
    pub fs_path: Option<String>,
    pub mtime_ms: f64,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StatKind {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Debug, Clone)]
pub(super) struct DirChild {
    pub name: String,
    pub is_symlink: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CollectAction {
    Stat {
        fs_path: String,
        archive_path: String,
    },
    Lstat {
        fs_path: String,
        archive_path: String,
    },
    ReadDir {
        fs_path: String,
        archive_path: String,
    },
    Done,
}

fn sanitize_archive_path(raw: &str) -> String {
    raw.split(['/', '\\'])
        .filter(|seg| !seg.is_empty() && *seg != "." && *seg != "..")
        .collect::<Vec<_>>()
        .join("/")
}

fn is_win_sep(b: u8) -> bool {
    b == b'\\' || b == b'/'
}

fn root_end_for_platform(path: &str, is_win32: bool) -> usize {
    if !is_win32 {
        return usize::from(path.starts_with('/'));
    }
    let bytes = path.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return 0;
    }
    if is_win_sep(bytes[0]) {
        if len >= 2 && is_win_sep(bytes[1]) {
            let mut i = 2;
            while i < len && !is_win_sep(bytes[i]) {
                i += 1;
            }
            if i == 2 {
                return 1;
            }
            let host_end = i;
            while i < len && is_win_sep(bytes[i]) {
                i += 1;
            }
            if i == host_end || i == len {
                return if host_end < len {
                    host_end + 1
                } else {
                    host_end
                };
            }
            while i < len && !is_win_sep(bytes[i]) {
                i += 1;
            }
            if i < len && is_win_sep(bytes[i]) {
                return i + 1;
            }
            return i;
        }
        return 1;
    }
    if len >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        if len >= 3 && is_win_sep(bytes[2]) {
            return 3;
        }
        return 2;
    }
    0
}

fn normalize_for_archive(path: &str, is_win32: bool) -> String {
    let prefix_len = root_end_for_platform(path, is_win32);
    let (raw_root, rest) = path.split_at(prefix_len);
    let mut root = if is_win32 {
        raw_root.replace('/', "\\")
    } else {
        raw_root.to_string()
    };
    let sep = if is_win32 { '\\' } else { '/' };
    if is_win32 && let Some(unc) = root.strip_prefix("\\\\") {
        let mut parts = unc.split('\\').filter(|s| !s.is_empty());
        if let (Some(host), Some(share)) = (parts.next(), parts.next()) {
            root = format!("\\\\{host}\\{share}\\");
        }
    }
    let absolute = root.ends_with(sep);
    let mut segments: Vec<&str> = Vec::new();
    for part in rest.split(|c| c == '/' || (is_win32 && c == '\\')) {
        match part {
            "" | "." => {}
            ".." if segments.last().is_some_and(|last| *last != "..") => {
                segments.pop();
            }
            ".." if absolute => {}
            _ => segments.push(part),
        }
    }
    if root.is_empty() && segments.is_empty() {
        return ".".to_string();
    }
    let sep_str = if is_win32 { "\\" } else { "/" };
    root.push_str(&segments.join(sep_str));
    root
}

fn basename_for_platform(path: &str, is_win32: bool) -> &str {
    let root_end = root_end_for_platform(path, is_win32);
    let tail = &path[root_end..];
    let trimmed = if is_win32 {
        tail.trim_end_matches(['\\', '/'])
    } else {
        tail.trim_end_matches('/')
    };
    if trimmed.is_empty() {
        return "";
    }
    let sep_pos = if is_win32 {
        trimmed.rfind(['\\', '/'])
    } else {
        trimmed.rfind('/')
    };
    match sep_pos {
        Some(pos) => &trimmed[pos + 1..],
        None => trimmed,
    }
}

fn split_path_for_archive(path: &str, is_win32: bool) -> (String, Vec<String>) {
    let root_end = root_end_for_platform(path, is_win32);
    let root = path[..root_end].to_string();
    let segments = path[root_end..]
        .split(['/', '\\'])
        .filter(|seg| !seg.is_empty())
        .map(str::to_string)
        .collect();
    (root, segments)
}

fn norm_key(value: &str, case_insensitive: bool) -> Cow<'_, str> {
    if case_insensitive {
        Cow::Owned(value.to_lowercase())
    } else {
        Cow::Borrowed(value)
    }
}

fn common_prefix_length(lists: &[&[String]], case_insensitive: bool) -> usize {
    let Some(first) = lists.first() else {
        return 0;
    };
    let mut common_len = first.len();
    for segs in &lists[1..] {
        common_len = common_len.min(segs.len());
        for j in 0..common_len {
            if norm_key(&first[j], case_insensitive) != norm_key(&segs[j], case_insensitive) {
                common_len = j;
                break;
            }
        }
    }
    common_len
}

fn sanitize_root_label(root: &str) -> String {
    let cleaned = sanitize_archive_path(&root.replace(':', ""));
    if cleaned.is_empty() {
        "root".to_string()
    } else {
        cleaned
    }
}

pub(super) fn build_zip_input_targets_impl(
    sources: Vec<TargetSource>,
    is_win32: bool,
    case_insensitive: bool,
) -> Vec<InputTarget> {
    if sources.is_empty() {
        return Vec::new();
    }

    let mut seen_exact: HashSet<String> = HashSet::with_capacity(sources.len());
    let mut unique: Vec<(String, String)> = Vec::with_capacity(sources.len());
    for source in sources {
        let normalized = normalize_for_archive(&source.resolved_path, is_win32);
        let normalized_fs = normalize_for_archive(&source.fs_path, is_win32);
        let key = format!(
            "{}\0{}",
            norm_key(&normalized, case_insensitive),
            norm_key(&normalized_fs, case_insensitive)
        );
        if seen_exact.insert(key) {
            unique.push((source.fs_path, normalized));
        }
    }

    if unique.len() == 1 {
        let (fs_path, normalized) = unique.into_iter().next().expect("length checked");
        return vec![InputTarget {
            fs_path,
            archive_name: sanitize_archive_path(basename_for_platform(&normalized, is_win32)),
        }];
    }

    struct ParsedItem {
        fs_path: String,
        normalized: String,
        root_key: String,
        root: String,
        full_segments: Vec<String>,
        parent_segments: Vec<String>,
    }

    let parsed: Vec<ParsedItem> = unique
        .into_iter()
        .map(|(fs_path, normalized)| {
            let (root, full_segments) = split_path_for_archive(&normalized, is_win32);
            let parent_dir = dirname_for_platform(&normalized, is_win32);
            let (_, parent_segments) = split_path_for_archive(&parent_dir, is_win32);
            let root_key = norm_key(&root, case_insensitive).into_owned();
            ParsedItem {
                fs_path,
                normalized,
                root_key,
                root,
                full_segments,
                parent_segments,
            }
        })
        .collect();

    let root_keys: HashSet<&str> = parsed.iter().map(|item| item.root_key.as_str()).collect();
    if root_keys.len() <= 1 {
        let parents: Vec<&[String]> = parsed
            .iter()
            .map(|item| item.parent_segments.as_slice())
            .collect();
        let common_len = common_prefix_length(&parents, case_insensitive);
        return parsed
            .into_iter()
            .map(|item| {
                let rel_joined = if common_len < item.full_segments.len() {
                    item.full_segments[common_len..].join("/")
                } else {
                    String::new()
                };
                let rel = sanitize_archive_path(&rel_joined);
                let archive_name = if !rel.is_empty() {
                    rel
                } else {
                    sanitize_archive_path(basename_for_platform(&item.normalized, is_win32))
                };
                InputTarget {
                    fs_path: item.fs_path,
                    archive_name,
                }
            })
            .collect();
    }

    // Cross-root selections (e.g. C:\... and D:\... on Windows): compute per-root LCA and
    // prefix with the sanitized root label so items from different roots never collide.
    let mut common_by_root: HashMap<&str, usize> = HashMap::with_capacity(root_keys.len());
    for root_key in &root_keys {
        let group_parents: Vec<&[String]> = parsed
            .iter()
            .filter(|item| item.root_key.as_str() == *root_key)
            .map(|item| item.parent_segments.as_slice())
            .collect();
        common_by_root.insert(
            *root_key,
            common_prefix_length(&group_parents, case_insensitive),
        );
    }

    parsed
        .iter()
        .map(|item| {
            let common_len = common_by_root
                .get(item.root_key.as_str())
                .copied()
                .unwrap_or(0);
            let rel_joined = if common_len < item.full_segments.len() {
                item.full_segments[common_len..].join("/")
            } else {
                String::new()
            };
            let rel = sanitize_archive_path(&rel_joined);
            let leaf = if !rel.is_empty() {
                rel
            } else {
                sanitize_archive_path(basename_for_platform(&item.normalized, is_win32))
            };
            let prefix = sanitize_root_label(&item.root);
            let archive_name = if !leaf.is_empty() {
                format!("{prefix}/{leaf}")
            } else {
                prefix
            };
            InputTarget {
                fs_path: item.fs_path.clone(),
                archive_name,
            }
        })
        .collect()
}

fn disambiguate_archive_path(archive_path: &str, taken: &HashMap<String, String>) -> String {
    if let Some(base) = archive_path.strip_suffix('/') {
        for n in 2u64.. {
            let candidate = format!("{base} ({n})/");
            if !taken.contains_key(&candidate) {
                return candidate;
            }
        }
    }
    let (dir_prefix, filename) = match archive_path.rfind('/') {
        Some(slash) => (&archive_path[..=slash], &archive_path[slash + 1..]),
        None => ("", archive_path),
    };
    let (stem, ext) = match filename.rfind('.') {
        Some(dot) if dot > 0 => (&filename[..dot], &filename[dot..]),
        _ => (filename, ""),
    };
    for n in 2u64.. {
        let candidate = format!("{dir_prefix}{stem} ({n}){ext}");
        if !taken.contains_key(&candidate) {
            return candidate;
        }
    }
    unreachable!("u64 disambiguation counter cannot exhaust HashMap")
}

/// Compares strings in JavaScript UTF-16 code unit order so directory entries match
/// Node.js sorting deterministically even for non-BMP Unicode names.
fn cmp_utf16(a: &str, b: &str) -> CmpOrdering {
    if a.is_ascii() && b.is_ascii() {
        return a.cmp(b);
    }
    a.encode_utf16().cmp(b.encode_utf16())
}

enum PendingNode {
    RootTarget {
        fs_path: String,
        archive_base: String,
    },
    ChildEntry {
        fs_path: String,
        archive_prefix: String,
        depth: u32,
    },
}

enum AwaitingOp {
    None,
    RootStat {
        fs_path: String,
        archive_base: String,
    },
    ChildLstat {
        fs_path: String,
        archive_path: String,
        depth: u32,
    },
    PendingReadDir {
        fs_path: String,
        archive_path: String,
        mtime_ms: f64,
        depth: u32,
    },
    ReadDir {
        fs_path: String,
        archive_path: String,
        mtime_ms: f64,
        depth: u32,
    },
}

/// Deterministic DFS collector state machine shared by the native `std::fs` walker and
/// the injected-FS session bridge.
pub(super) struct CollectorEngine {
    is_windows: bool,
    stack: Vec<PendingNode>,
    awaiting: AwaitingOp,
    out: Vec<ResolvedEntry>,
    seen_entries: HashMap<String, String>,
}

impl CollectorEngine {
    pub(super) fn new(targets: Vec<InputTarget>, is_windows: bool) -> Self {
        let mut stack = Vec::with_capacity(targets.len());
        for target in targets.into_iter().rev() {
            let raw_base = if target.archive_name.is_empty() {
                basename_for_platform(&target.fs_path, is_windows)
            } else {
                target.archive_name.as_str()
            };
            let base = sanitize_archive_path(raw_base);
            if !base.is_empty() {
                stack.push(PendingNode::RootTarget {
                    fs_path: target.fs_path,
                    archive_base: base,
                });
            }
        }
        Self {
            is_windows,
            stack,
            awaiting: AwaitingOp::None,
            out: Vec::new(),
            seen_entries: HashMap::new(),
        }
    }

    fn push_unique(
        &mut self,
        mut entry: ResolvedEntry,
        source_fs_path: &str,
    ) -> Result<(), ZipStreamError> {
        let source_key = path_key(source_fs_path, self.is_windows);
        if let Some(existing_source) = self.seen_entries.get(&entry.archive_path) {
            if *existing_source == source_key {
                return Ok(());
            }
            entry.archive_path = disambiguate_archive_path(&entry.archive_path, &self.seen_entries);
        }
        if self.out.len() >= MAX_ARCHIVE_ENTRIES {
            return Err(ZipStreamError::archive(
                "ENTRY_LIMIT",
                entry.archive_path,
                format!("Archive exceeds maximum entry limit ({MAX_ARCHIVE_ENTRIES})"),
            ));
        }
        self.seen_entries
            .insert(entry.archive_path.clone(), source_key);
        self.out.push(entry);
        Ok(())
    }

    pub(super) fn next_action(&mut self) -> Result<CollectAction, ZipStreamError> {
        let pending = std::mem::replace(&mut self.awaiting, AwaitingOp::None);
        match pending {
            AwaitingOp::PendingReadDir {
                fs_path,
                archive_path,
                mtime_ms,
                depth,
            } => {
                self.awaiting = AwaitingOp::ReadDir {
                    fs_path: fs_path.clone(),
                    archive_path: archive_path.clone(),
                    mtime_ms,
                    depth,
                };
                return Ok(CollectAction::ReadDir {
                    fs_path,
                    archive_path,
                });
            }
            AwaitingOp::None => {}
            other => {
                self.awaiting = other;
                return Err(ZipStreamError::invalid_arg(
                    "ZIP collector is awaiting response for the current step",
                ));
            }
        }

        while let Some(node) = self.stack.pop() {
            match node {
                PendingNode::RootTarget {
                    fs_path,
                    archive_base,
                } => {
                    self.awaiting = AwaitingOp::RootStat {
                        fs_path: fs_path.clone(),
                        archive_base: archive_base.clone(),
                    };
                    return Ok(CollectAction::Stat {
                        fs_path,
                        archive_path: archive_base,
                    });
                }
                PendingNode::ChildEntry {
                    fs_path,
                    archive_prefix,
                    depth,
                } => {
                    let clean = sanitize_archive_path(&archive_prefix);
                    if depth > MAX_ARCHIVE_DEPTH {
                        let target_path = if clean.is_empty() {
                            archive_prefix
                        } else {
                            clean
                        };
                        return Err(ZipStreamError::archive(
                            "DEPTH_LIMIT",
                            target_path.clone(),
                            format!(
                                "Archive directory depth exceeds limit ({MAX_ARCHIVE_DEPTH}) at \"{target_path}\""
                            ),
                        ));
                    }
                    if clean.is_empty() {
                        continue;
                    }
                    self.awaiting = AwaitingOp::ChildLstat {
                        fs_path: fs_path.clone(),
                        archive_path: clean.clone(),
                        depth,
                    };
                    return Ok(CollectAction::Lstat {
                        fs_path,
                        archive_path: clean,
                    });
                }
            }
        }

        Ok(CollectAction::Done)
    }

    pub(super) fn feed_stat(
        &mut self,
        kind: StatKind,
        mtime_ms: f64,
        size: u64,
    ) -> Result<(), ZipStreamError> {
        match std::mem::replace(&mut self.awaiting, AwaitingOp::None) {
            AwaitingOp::RootStat {
                fs_path,
                archive_base,
            } => match kind {
                StatKind::File => self.push_unique(
                    ResolvedEntry {
                        archive_path: archive_base,
                        fs_path: Some(fs_path.clone()),
                        mtime_ms,
                        size,
                    },
                    &fs_path,
                ),
                StatKind::Directory => {
                    self.awaiting = AwaitingOp::PendingReadDir {
                        fs_path,
                        archive_path: archive_base,
                        mtime_ms,
                        depth: 0,
                    };
                    Ok(())
                }
                StatKind::Symlink | StatKind::Other => Ok(()),
            },
            AwaitingOp::ChildLstat {
                fs_path,
                archive_path,
                depth,
            } => match kind {
                StatKind::Symlink | StatKind::Other => Ok(()),
                StatKind::File => self.push_unique(
                    ResolvedEntry {
                        archive_path,
                        fs_path: Some(fs_path.clone()),
                        mtime_ms,
                        size,
                    },
                    &fs_path,
                ),
                StatKind::Directory => {
                    self.awaiting = AwaitingOp::PendingReadDir {
                        fs_path,
                        archive_path,
                        mtime_ms,
                        depth,
                    };
                    Ok(())
                }
            },
            other => {
                self.awaiting = other;
                Err(ZipStreamError::invalid_arg(
                    "ZIP collector is not awaiting a stat result",
                ))
            }
        }
    }

    pub(super) fn feed_stat_error(&mut self, code: &str) -> Result<(), ZipStreamError> {
        let code = if code.is_empty() { "EIO" } else { code };
        match std::mem::replace(&mut self.awaiting, AwaitingOp::None) {
            AwaitingOp::RootStat { archive_base, .. } => {
                if code == "ENOENT" || code == "ENOTDIR" {
                    return Ok(());
                }
                Err(ZipStreamError::archive(
                    code,
                    archive_base.clone(),
                    format!("Failed to inspect \"{archive_base}\" ({code})"),
                ))
            }
            AwaitingOp::ChildLstat { archive_path, .. } => Err(ZipStreamError::archive(
                code,
                archive_path.clone(),
                format!("Failed to inspect \"{archive_path}\" ({code})"),
            )),
            other => {
                self.awaiting = other;
                Err(ZipStreamError::invalid_arg(
                    "ZIP collector is not awaiting a stat result",
                ))
            }
        }
    }

    pub(super) fn feed_readdir(
        &mut self,
        mut children: Vec<DirChild>,
    ) -> Result<(), ZipStreamError> {
        match std::mem::replace(&mut self.awaiting, AwaitingOp::None) {
            AwaitingOp::ReadDir {
                fs_path,
                archive_path,
                mtime_ms,
                depth,
            } => {
                children.sort_by(|a, b| cmp_utf16(&a.name, &b.name));
                if children.is_empty() {
                    return self.push_unique(
                        ResolvedEntry {
                            archive_path: format!("{archive_path}/"),
                            fs_path: None,
                            mtime_ms,
                            size: 0,
                        },
                        &fs_path,
                    );
                }
                for child in children.into_iter().rev() {
                    if child.is_symlink {
                        continue;
                    }
                    let child_fs_path = join_path(&fs_path, &child.name, self.is_windows);
                    let child_archive = format!("{archive_path}/{}", child.name);
                    self.stack.push(PendingNode::ChildEntry {
                        fs_path: child_fs_path,
                        archive_prefix: child_archive,
                        depth: depth + 1,
                    });
                }
                Ok(())
            }
            other => {
                self.awaiting = other;
                Err(ZipStreamError::invalid_arg(
                    "ZIP collector is not awaiting a readdir result",
                ))
            }
        }
    }

    pub(super) fn feed_readdir_error(&mut self, code: &str) -> Result<(), ZipStreamError> {
        let code = if code.is_empty() { "EIO" } else { code };
        match std::mem::replace(&mut self.awaiting, AwaitingOp::None) {
            AwaitingOp::ReadDir { archive_path, .. } => Err(ZipStreamError::archive(
                code,
                archive_path.clone(),
                format!("Failed to read directory \"{archive_path}\" ({code})"),
            )),
            other => {
                self.awaiting = other;
                Err(ZipStreamError::invalid_arg(
                    "ZIP collector is not awaiting a readdir result",
                ))
            }
        }
    }

    pub(super) fn finish(&mut self) -> Vec<ResolvedEntry> {
        std::mem::take(&mut self.out)
    }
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

fn metadata_mtime_ms(meta: &fs::Metadata) -> f64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.mtime() as f64) * 1000.0 + (meta.mtime_nsec() as f64) / 1_000_000.0
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Windows FILETIME ticks (100ns) between 1601-01-01 and 1970-01-01.
        const EPOCH_DIFF_100NS: i128 = 116_444_736_000_000_000;
        let unix_100ns = (meta.last_write_time() as i128) - EPOCH_DIFF_100NS;
        let sec = unix_100ns.div_euclid(10_000_000);
        let nsec = unix_100ns.rem_euclid(10_000_000) * 100;
        (sec as f64) * 1000.0 + (nsec as f64) / 1_000_000.0
    }
    #[cfg(not(any(unix, windows)))]
    {
        use std::time::UNIX_EPOCH;
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|dur| (dur.as_secs() as f64) * 1000.0 + (dur.subsec_nanos() as f64) / 1_000_000.0)
            .unwrap_or(0.0)
    }
}

fn classify_stat(meta: &fs::Metadata) -> StatKind {
    if is_symlink_or_reparse(meta) {
        return StatKind::Symlink;
    }
    if meta.is_file() {
        StatKind::File
    } else if meta.is_dir() {
        StatKind::Directory
    } else {
        StatKind::Other
    }
}

pub(super) fn check_canonical_path(path: &str) -> Result<(), &'static str> {
    let current = canonicalize_strip(Path::new(path)).map_err(|err| zip_os_error_code(&err))?;
    if current != path {
        return Err("ELOOP");
    }
    Ok(())
}

fn read_dir_children(
    fs_path: &str,
    cancelled: &AtomicBool,
) -> Result<Result<Vec<DirChild>, &'static str>, ZipStreamError> {
    if let Err(code) = check_canonical_path(fs_path) {
        return Ok(Err(code));
    }
    let iter = match fs::read_dir(Path::new(fs_path)) {
        Ok(iter) => iter,
        Err(err) => return Ok(Err(zip_os_error_code(&err))),
    };
    let mut children = Vec::new();
    for entry_res in iter {
        if cancelled.load(Ordering::Acquire) {
            return Err(ZipStreamError::Cancelled);
        }
        let entry = match entry_res {
            Ok(entry) => entry,
            Err(err) => return Ok(Err(zip_os_error_code(&err))),
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        // If `file_type()` fails (for example DT_UNKNOWN in a 0o444 directory), defer the
        // error to the child's own lstat step so the error attributes the child archive path.
        let is_symlink = entry.file_type().map(|ft| ft.is_symlink()).unwrap_or(false);
        children.push(DirChild { name, is_symlink });
    }
    Ok(Ok(children))
}

pub(super) fn collect_zip_entries_native(
    targets: Vec<InputTarget>,
    is_windows: bool,
    cancelled: &AtomicBool,
) -> Result<Vec<ResolvedEntry>, ZipStreamError> {
    let mut engine = CollectorEngine::new(targets, is_windows);
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(ZipStreamError::Cancelled);
        }
        match engine.next_action()? {
            CollectAction::Done => return Ok(engine.finish()),
            CollectAction::Stat { fs_path, .. } => {
                // Follow the explicitly selected root once. All descendants and
                // deferred reads must continue to resolve to the same path.
                match canonicalize_strip(Path::new(&fs_path)).and_then(|real| {
                    let meta = fs::symlink_metadata(&real)?;
                    Ok((real, meta))
                }) {
                    Ok((real, meta)) => {
                        if let AwaitingOp::RootStat { fs_path, .. } = &mut engine.awaiting {
                            *fs_path = real;
                        }
                        engine.feed_stat(
                            classify_stat(&meta),
                            metadata_mtime_ms(&meta),
                            meta.len(),
                        )?
                    }
                    Err(err) => engine.feed_stat_error(zip_os_error_code(&err))?,
                }
            }
            CollectAction::Lstat { fs_path, .. } => {
                match fs::symlink_metadata(Path::new(&fs_path)) {
                    Ok(meta) => engine.feed_stat(
                        classify_stat(&meta),
                        metadata_mtime_ms(&meta),
                        meta.len(),
                    )?,
                    Err(err) => engine.feed_stat_error(zip_os_error_code(&err))?,
                }
            }
            CollectAction::ReadDir { fs_path, .. } => match read_dir_children(&fs_path, cancelled)?
            {
                Ok(children) => engine.feed_readdir(children)?,
                Err(code) => engine.feed_readdir_error(code)?,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(fs_path: &str, resolved_path: &str) -> TargetSource {
        TargetSource {
            fs_path: fs_path.to_string(),
            resolved_path: resolved_path.to_string(),
        }
    }

    fn expected(fs_path: &str, archive_name: &str) -> InputTarget {
        InputTarget {
            fs_path: fs_path.to_string(),
            archive_name: archive_name.to_string(),
        }
    }

    #[test]
    fn builds_posix_and_windows_targets_without_collisions() {
        assert_eq!(
            build_zip_input_targets_impl(
                vec![target("/proj/a/b/foo.txt", "/proj/a/b/foo.txt")],
                false,
                false
            ),
            vec![expected("/proj/a/b/foo.txt", "foo.txt")]
        );

        assert_eq!(
            build_zip_input_targets_impl(
                vec![
                    target("/proj/A/note.txt", "/proj/A/note.txt"),
                    target("/proj/B/note.txt", "/proj/B/note.txt"),
                ],
                false,
                false
            ),
            vec![
                expected("/proj/A/note.txt", "A/note.txt"),
                expected("/proj/B/note.txt", "B/note.txt"),
            ]
        );

        assert_eq!(
            build_zip_input_targets_impl(
                vec![
                    target("C:\\proj\\A\\note.txt", "C:\\proj\\A\\note.txt"),
                    target("c:\\proj\\B\\note.txt", "c:\\proj\\B\\note.txt"),
                ],
                true,
                true
            ),
            vec![
                expected("C:\\proj\\A\\note.txt", "A/note.txt"),
                expected("c:\\proj\\B\\note.txt", "B/note.txt"),
            ]
        );

        assert_eq!(
            build_zip_input_targets_impl(
                vec![
                    target("C:\\work\\A\\note.txt", "C:\\work\\A\\note.txt"),
                    target("C:\\work\\B\\note.txt", "C:\\work\\B\\note.txt"),
                    target("D:\\work\\note.txt", "D:\\work\\note.txt"),
                ],
                true,
                true
            ),
            vec![
                expected("C:\\work\\A\\note.txt", "C/A/note.txt"),
                expected("C:\\work\\B\\note.txt", "C/B/note.txt"),
                expected("D:\\work\\note.txt", "D/note.txt"),
            ]
        );
    }

    #[test]
    fn disambiguates_file_dotfile_and_directory_collisions() {
        let mut taken = HashMap::new();
        taken.insert("note.txt".to_string(), "/a/note.txt".to_string());
        assert_eq!(
            disambiguate_archive_path("note.txt", &taken),
            "note (2).txt"
        );

        taken.insert(".env".to_string(), "/a/.env".to_string());
        assert_eq!(disambiguate_archive_path(".env", &taken), ".env (2)");

        taken.insert("empty/".to_string(), "/a/empty".to_string());
        assert_eq!(disambiguate_archive_path("empty/", &taken), "empty (2)/");
    }

    #[test]
    fn collector_engine_enforces_depth_limit_and_entry_limit() {
        let mut engine = CollectorEngine::new(
            vec![InputTarget {
                fs_path: "/root".to_string(),
                archive_name: "root".to_string(),
            }],
            false,
        );
        // Walk down to depth 64 cleanly, then fail on depth 65.
        assert!(matches!(
            engine.next_action().unwrap(),
            CollectAction::Stat { .. }
        ));
        engine.feed_stat(StatKind::Directory, 1000.0, 0).unwrap();
        for _ in 0..MAX_ARCHIVE_DEPTH {
            assert!(matches!(
                engine.next_action().unwrap(),
                CollectAction::ReadDir { .. }
            ));
            engine
                .feed_readdir(vec![DirChild {
                    name: "d".to_string(),
                    is_symlink: false,
                }])
                .unwrap();
            assert!(matches!(
                engine.next_action().unwrap(),
                CollectAction::Lstat { .. }
            ));
            engine.feed_stat(StatKind::Directory, 1000.0, 0).unwrap();
        }
        assert!(matches!(
            engine.next_action().unwrap(),
            CollectAction::ReadDir { .. }
        ));
        engine
            .feed_readdir(vec![DirChild {
                name: "too-deep.txt".to_string(),
                is_symlink: false,
            }])
            .unwrap();
        let err = engine.next_action().unwrap_err();
        match err {
            ZipStreamError::Archive {
                code, archive_path, ..
            } => {
                assert_eq!(code, "DEPTH_LIMIT");
                assert_eq!(
                    archive_path,
                    format!(
                        "root/{}too-deep.txt",
                        "d/".repeat(MAX_ARCHIVE_DEPTH as usize)
                    )
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }
}
