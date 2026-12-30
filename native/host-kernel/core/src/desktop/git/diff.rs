//! Native local working-tree `diff` preview for plain UTF-8 files.
//!
//! Mirrors the single working-tree `'diff'` (`oid: null`) wire payload produced by
//! `preview(diff, file)` in `native/desktop/preview/live-git.ts` backed by
//! `readFileDiff` in `src/agent-host/git/details.ts`.
//!
//! Runs synchronously on a dedicated non-UI host thread. Any symlink, junction,
//! path traversal, unusual encoding, repository filter, redaction/control trigger,
//! large two-sided patch, or Git error returns `Err("needs_host")` so the caller
//! delegates to the full Node.js host service instead of guessing.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

const NEEDS_HOST: &str = "needs_host";

const DIFF_SIDE_LIMIT: u64 = 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 8_000;
const LARGE_DISK_BINARY_SNIFF_BYTES: usize = 8 * 1024;

const MAX_PREVIEW_LINES: usize = 200;
const MAX_PREVIEW_CHARS: usize = 200_000;
const MAX_PREVIEW_LINE_CHARS: usize = 8_192;
const PREVIEW_CHAR_BUDGET: isize = 64 * 1024;

const DIFF_MAX_LINES: usize = 20_000;
const DIFF_MAX_MYERS_D: usize = 1_500;

const MAX_PATH_U16: usize = 4_096;
const MAX_SEGMENT_U16: usize = 255;
const REDACTED: &str = "<redacted>";

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Computes wire DATA for a single working-tree `'diff'` (`oid: null`) request.
///
/// `root` is an authorized local repository root and `file` is one projected
/// `filesForPane(status)` entry. Returns `Err("needs_host")` whenever exact
/// fidelity or safety requires the full host service.
pub fn diff(root: &Path, file: &Value) -> Result<Value, &'static str> {
    diff_with(root, file, super::run, super::safe_text)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    Untracked,
}

struct ParsedFile<'a> {
    path: &'a str,
    old_path: Option<&'a str>,
    status: FileStatus,
}

enum Side {
    Missing,
    Binary,
    TooLarge,
    Text(String),
}

enum HeadEntry {
    Missing,
    Blob { size: u64 },
}

fn diff_with<R, S>(
    root: &Path,
    file: &Value,
    run_git: R,
    is_safe_text: S,
) -> Result<Value, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    let parsed = parse_file(file, &is_safe_text)?;
    let old_name = parsed.old_path.unwrap_or(parsed.path);
    let canonical_root = validate_repo_root(root)?;
    let disk_side = read_disk_side(&canonical_root, parsed.path)?;
    let head_entry = probe_head_entry(root, old_name, parsed.path, parsed.status, &run_git)?;

    if matches!(disk_side, Side::Binary) {
        return Ok(with_encoding(json!({ "kind": "binary" }), None, None));
    }

    let head_side = match (&head_entry, &disk_side) {
        (HeadEntry::Blob { .. }, Side::TooLarge) => return Err(NEEDS_HOST),
        (HeadEntry::Blob { size }, Side::Text(_)) if *size > DIFF_SIDE_LIMIT => {
            return Err(NEEDS_HOST);
        }
        (HeadEntry::Blob { size }, Side::Missing) if *size > DIFF_SIDE_LIMIT => {
            return Ok(with_encoding(json!({ "kind": "large" }), None, None));
        }
        (HeadEntry::Missing, Side::TooLarge) => {
            return Ok(with_encoding(json!({ "kind": "large" }), None, None));
        }
        (HeadEntry::Missing, Side::Missing) => return Err(NEEDS_HOST),
        (HeadEntry::Missing, Side::Text(_)) => Side::Missing,
        (HeadEntry::Blob { size }, _) => read_head_blob(root, old_name, *size, &run_git)?,
        (_, Side::Binary) => unreachable!(),
    };

    build_preview(head_side, disk_side, parsed.status, &is_safe_text)
}

fn parse_file<'a, S>(file: &'a Value, is_safe_text: &S) -> Result<ParsedFile<'a>, &'static str>
where
    S: Fn(&str) -> bool,
{
    let obj = file.as_object().ok_or(NEEDS_HOST)?;
    let path = obj.get("path").and_then(Value::as_str).ok_or(NEEDS_HOST)?;
    if !is_valid_rel_path(path, is_safe_text) {
        return Err(NEEDS_HOST);
    }
    let old_path = match obj.get("oldPath") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if is_valid_rel_path(s, is_safe_text) => Some(s.as_str()),
        Some(_) => return Err(NEEDS_HOST),
    };
    let status = match obj.get("status").and_then(Value::as_str) {
        Some("added") => FileStatus::Added,
        Some("modified") => FileStatus::Modified,
        Some("deleted") => FileStatus::Deleted,
        Some("renamed") => FileStatus::Renamed,
        Some("copied") => FileStatus::Copied,
        Some("untracked") => FileStatus::Untracked,
        _ => return Err(NEEDS_HOST),
    };
    if old_path.is_some() && !matches!(status, FileStatus::Renamed | FileStatus::Copied) {
        return Err(NEEDS_HOST);
    }
    Ok(ParsedFile {
        path,
        old_path,
        status,
    })
}

fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    text.bytes()
        .map(|b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
        .sum()
}

fn is_windows_device_name(segment: &str) -> bool {
    let stem = segment
        .split_once('.')
        .map_or(segment, |(name, _)| name.trim_end_matches(' '));
    let prefix = stem.to_ascii_lowercase();
    if matches!(
        prefix.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) {
        return true;
    }
    if let Some(num) = prefix
        .strip_prefix("com")
        .or_else(|| prefix.strip_prefix("lpt"))
    {
        let mut iter = num.chars();
        if let (Some(d), None) = (iter.next(), iter.next()) {
            return matches!(d, '0'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}');
        }
    }
    false
}

fn is_git_or_short_alias(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    segment.eq_ignore_ascii_case(".git")
        || (bytes.len() > 4
            && bytes[..4].eq_ignore_ascii_case(b"git~")
            && bytes[4..].iter().all(u8::is_ascii_digit))
}

fn is_valid_rel_path<S>(value: &str, is_safe_text: &S) -> bool
where
    S: Fn(&str) -> bool,
{
    if value.is_empty()
        || utf16_len(value) > MAX_PATH_U16
        || value.contains('\\')
        || value.contains(REDACTED)
        || value.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
                || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
        })
        || !is_safe_text(value)
    {
        return false;
    }
    value.split('/').all(|part| {
        !part.is_empty()
            && utf16_len(part) <= MAX_SEGMENT_U16
            && !part.ends_with('.')
            && !part.ends_with(' ')
            && !is_windows_device_name(part)
            && !is_git_or_short_alias(part)
    })
}

struct CanonicalRoot {
    path: PathBuf,
    #[cfg(unix)]
    dev: u64,
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::{FileTypeExt, MetadataExt};
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
        let ft = meta.file_type();
        ft.is_symlink() || ft.is_symlink_dir() || ft.is_symlink_file()
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn is_gone_error(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) {
        return true;
    }
    #[cfg(windows)]
    if let Some(raw) = err.raw_os_error() {
        return matches!(raw as u32, 2 | 3 | 15 | 267);
    }
    false
}

fn validate_repo_root(root: &Path) -> Result<CanonicalRoot, &'static str> {
    let raw = root.to_str().ok_or(NEEDS_HOST)?;
    if raw.is_empty() || raw.contains('\0') || !root.is_absolute() {
        return Err(NEEDS_HOST);
    }
    if cfg!(windows) {
        if raw.starts_with(r"\\.\") || raw.starts_with(r"\??\") {
            return Err(NEEDS_HOST);
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\")
            && rest.as_bytes().len() >= 5
            && rest.as_bytes()[..5].eq_ignore_ascii_case(b"pipe\\")
        {
            return Err(NEEDS_HOST);
        }
    }
    let raw_meta = fs::symlink_metadata(root).map_err(|_| NEEDS_HOST)?;
    if !raw_meta.is_dir() || is_symlink_or_reparse(&raw_meta) {
        return Err(NEEDS_HOST);
    }
    let canonical = fs::canonicalize(root).map_err(|_| NEEDS_HOST)?;
    let meta = fs::symlink_metadata(&canonical).map_err(|_| NEEDS_HOST)?;
    if !meta.is_dir() || is_symlink_or_reparse(&meta) {
        return Err(NEEDS_HOST);
    }
    // Require a direct `.git` dir or worktree gitfile so `root` is a repo toplevel.
    let git_meta = fs::symlink_metadata(canonical.join(".git")).map_err(|_| NEEDS_HOST)?;
    if is_symlink_or_reparse(&git_meta) || (!git_meta.is_dir() && !git_meta.is_file()) {
        return Err(NEEDS_HOST);
    }
    #[cfg(unix)]
    let dev = {
        use std::os::unix::fs::MetadataExt;
        meta.dev()
    };
    Ok(CanonicalRoot {
        path: canonical,
        #[cfg(unix)]
        dev,
    })
}

fn verify_confined_segments(root: &Path, canonical: &Path, segments: &[&str]) -> bool {
    let Ok(rel) = canonical.strip_prefix(root) else {
        return false;
    };
    let mut comps = rel.components();
    for seg in segments {
        let Some(Component::Normal(os)) = comps.next() else {
            return false;
        };
        let Some(name) = os.to_str() else {
            return false;
        };
        let same = if cfg!(windows) {
            name == *seg || name.to_lowercase() == seg.to_lowercase()
        } else {
            name == *seg
        };
        if !same {
            return false;
        }
    }
    comps.next().is_none()
}

fn read_disk_side(root: &CanonicalRoot, rel: &str) -> Result<Side, &'static str> {
    let segments: Vec<&str> = rel.split('/').collect();
    let mut current = root.path.clone();

    for (idx, seg) in segments.iter().enumerate() {
        current.push(seg);
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(err) if is_gone_error(&err) => return Ok(Side::Missing),
            Err(_) => return Err(NEEDS_HOST),
        };
        if is_symlink_or_reparse(&meta) {
            return Err(NEEDS_HOST);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != root.dev {
                return Err(NEEDS_HOST);
            }
        }
        if idx + 1 < segments.len() {
            if meta.is_dir() {
                continue;
            }
            // Parent folder was replaced by a regular file; child does not exist.
            return if meta.is_file() {
                Ok(Side::Missing)
            } else {
                Err(NEEDS_HOST)
            };
        }
        if meta.is_dir() {
            return Ok(Side::Missing);
        }
        if !meta.is_file() {
            return Err(NEEDS_HOST);
        }
        return read_regular_file(root, &current, &segments, &meta);
    }
    Err(NEEDS_HOST)
}

fn read_regular_file(
    root: &CanonicalRoot,
    current: &Path,
    segments: &[&str],
    pre: &fs::Metadata,
) -> Result<Side, &'static str> {
    let canonical = fs::canonicalize(current).map_err(|_| NEEDS_HOST)?;
    if !verify_confined_segments(&root.path, &canonical, segments) {
        return Err(NEEDS_HOST);
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = match opts.open(&canonical) {
        Ok(file) => file,
        Err(err) if is_gone_error(&err) => return Ok(Side::Missing),
        Err(_) => return Err(NEEDS_HOST),
    };
    let post = file.metadata().map_err(|_| NEEDS_HOST)?;
    if is_symlink_or_reparse(&post) || !post.is_file() {
        return Err(NEEDS_HOST);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if post.dev() != pre.dev() || post.ino() != pre.ino() || post.nlink() > 1 {
            return Err(NEEDS_HOST);
        }
    }
    #[cfg(not(unix))]
    let _ = pre;

    if post.len() > DIFF_SIDE_LIMIT {
        let mut probe = Vec::with_capacity(LARGE_DISK_BINARY_SNIFF_BYTES);
        file.take(LARGE_DISK_BINARY_SNIFF_BYTES as u64)
            .read_to_end(&mut probe)
            .map_err(|_| NEEDS_HOST)?;
        return classify_large_probe(&probe);
    }

    let mut bytes = Vec::with_capacity((post.len() as usize).min(64 * 1024));
    file.take(DIFF_SIDE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| NEEDS_HOST)?;
    if (bytes.len() as u64) > DIFF_SIDE_LIMIT {
        return classify_large_probe(&bytes[..bytes.len().min(LARGE_DISK_BINARY_SNIFF_BYTES)]);
    }
    if has_utf16_bom(&bytes) {
        return Err(NEEDS_HOST);
    }
    if bytes[..bytes.len().min(BINARY_SNIFF_BYTES)].contains(&0) {
        return Ok(Side::Binary);
    }
    String::from_utf8(bytes)
        .map(Side::Text)
        .map_err(|_| NEEDS_HOST)
}

fn has_utf16_bom(bytes: &[u8]) -> bool {
    bytes.len() >= 2
        && ((bytes[0] == 0xff && bytes[1] == 0xfe) || (bytes[0] == 0xfe && bytes[1] == 0xff))
}

fn classify_large_probe(probe: &[u8]) -> Result<Side, &'static str> {
    if has_utf16_bom(probe) {
        return Err(NEEDS_HOST);
    }
    Ok(if probe.contains(&0) {
        Side::Binary
    } else {
        Side::TooLarge
    })
}

fn run_with_pathspec<'a, R>(
    root: &Path,
    path: &'a str,
    args: &[&'a str],
    run_git: &R,
) -> Result<String, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    let mut full = Vec::with_capacity(args.len() + 3);
    if path.contains(['[', ']']) {
        full.push("--literal-pathspecs");
    }
    full.extend_from_slice(args);
    full.push("--");
    full.push(path);
    run_git(root, &full)
}

fn probe_head_entry<R>(
    root: &Path,
    old_name: &str,
    path: &str,
    status: FileStatus,
    run_git: &R,
) -> Result<HeadEntry, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    match run_with_pathspec(root, old_name, &["ls-tree", "-z", "-l", "HEAD"], run_git) {
        Ok(output) => parse_ls_tree_entry(&output, old_name),
        Err(_) if matches!(status, FileStatus::Added | FileStatus::Untracked) => {
            let out = run_with_pathspec(
                root,
                path,
                &[
                    "status",
                    "--porcelain=v2",
                    "--branch",
                    "-z",
                    "--untracked-files=no",
                ],
                run_git,
            )?;
            if out.split('\0').any(|rec| rec == "# branch.oid (initial)") {
                Ok(HeadEntry::Missing)
            } else {
                Err(NEEDS_HOST)
            }
        }
        Err(_) => Err(NEEDS_HOST),
    }
}

fn parse_ls_tree_entry(output: &str, expected_path: &str) -> Result<HeadEntry, &'static str> {
    if output.is_empty() {
        return Ok(HeadEntry::Missing);
    }
    let record = output.strip_suffix('\0').ok_or(NEEDS_HOST)?;
    if record.contains('\0') {
        return Err(NEEDS_HOST);
    }
    let (meta, entry_path) = record.split_once('\t').ok_or(NEEDS_HOST)?;
    if entry_path != expected_path {
        return Err(NEEDS_HOST);
    }
    let mut parts = meta.split_ascii_whitespace();
    let (Some(mode), Some(obj_type), Some(oid), Some(size_str), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(NEEDS_HOST);
    };
    if !(oid.len() == 40 || oid.len() == 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(NEEDS_HOST);
    }
    if mode == "120000" {
        return Err(NEEDS_HOST);
    }
    if obj_type != "blob" {
        return Ok(HeadEntry::Missing);
    }
    if mode.len() != 6
        || !mode.starts_with("100")
        || !mode.bytes().all(|b| matches!(b, b'0'..=b'7'))
        || size_str.is_empty()
        || !size_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(NEEDS_HOST);
    }
    let size = size_str.parse::<u64>().map_err(|_| NEEDS_HOST)?;
    Ok(HeadEntry::Blob { size })
}

fn read_head_blob<R>(
    root: &Path,
    old_name: &str,
    size: u64,
    run_git: &R,
) -> Result<Side, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    // Refuse external smudge filters and non-UTF-8 working-tree encodings before `--filters`.
    let attr_out = run_git(
        root,
        &[
            "check-attr",
            "-z",
            "filter",
            "working-tree-encoding",
            "--",
            old_name,
        ],
    )?;
    let fields: Vec<&str> = attr_out
        .strip_suffix('\0')
        .ok_or(NEEDS_HOST)?
        .split('\0')
        .collect();
    if fields.len() != 6
        || fields[0] != old_name
        || fields[1] != "filter"
        || !matches!(fields[2], "unspecified" | "unset")
        || fields[3] != old_name
        || fields[4] != "working-tree-encoding"
        || !matches!(fields[5], "unspecified" | "unset")
    {
        return Err(NEEDS_HOST);
    }
    if size == 0 {
        return Ok(Side::Text(String::new()));
    }
    let spec = format!("HEAD:{old_name}");
    let text = run_git(root, &["cat-file", "--filters", &spec])?;
    let bytes = text.as_bytes();
    if has_utf16_bom(bytes) {
        return Err(NEEDS_HOST);
    }
    if bytes[..bytes.len().min(BINARY_SNIFF_BYTES)].contains(&0) {
        return Ok(Side::Binary);
    }
    Ok(Side::Text(text))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Equal,
    Delete,
    Insert,
}

fn with_encoding(mut payload: Value, before: Option<&str>, after: Option<&str>) -> Value {
    if let Value::Object(ref mut map) = payload {
        map.insert(
            "encoding".to_owned(),
            json!({ "before": before, "after": after, "chosen": Value::Null }),
        );
    }
    payload
}

fn build_preview<S>(
    old_side: Side,
    new_side: Side,
    status: FileStatus,
    is_safe_text: &S,
) -> Result<Value, &'static str>
where
    S: Fn(&str) -> bool,
{
    if matches!(old_side, Side::Binary) || matches!(new_side, Side::Binary) {
        return Ok(with_encoding(json!({ "kind": "binary" }), None, None));
    }
    if matches!(old_side, Side::TooLarge) || matches!(new_side, Side::TooLarge) {
        return Ok(with_encoding(json!({ "kind": "large" }), None, None));
    }

    let old_text = match old_side {
        Side::Text(s) => Some(s),
        Side::Missing => None,
        Side::Binary | Side::TooLarge => unreachable!(),
    };
    let new_text = match new_side {
        Side::Text(s) => Some(s),
        Side::Missing => None,
        Side::Binary | Side::TooLarge => unreachable!(),
    };
    let b_enc = old_text.as_ref().map(|_| "utf-8");
    let a_enc = new_text.as_ref().map(|_| "utf-8");

    if old_text == new_text && status == FileStatus::Renamed {
        return Ok(with_encoding(json!({ "kind": "renamed" }), b_enc, a_enc));
    }
    if old_text.is_none() && new_text.as_deref() == Some("") {
        return Ok(with_encoding(json!({ "kind": "emptyAdded" }), b_enc, a_enc));
    }
    if old_text.as_deref() == Some("") && new_text.is_none() {
        return Ok(with_encoding(
            json!({ "kind": "emptyDeleted" }),
            b_enc,
            a_enc,
        ));
    }
    if old_text == new_text {
        return Ok(with_encoding(json!({ "kind": "same" }), b_enc, a_enc));
    }

    let total_u16 = old_text
        .as_deref()
        .map_or(0, utf16_len)
        .saturating_add(new_text.as_deref().map_or(0, utf16_len));
    if total_u16 > MAX_PREVIEW_CHARS {
        return Ok(with_encoding(json!({ "kind": "large" }), b_enc, a_enc));
    }

    let before = old_text.as_deref().unwrap_or("");
    let after = new_text.as_deref().unwrap_or("");
    if !is_safe_text(before) || !is_safe_text(after) {
        return Err(NEEDS_HOST);
    }

    let old_lines: Vec<&str> = if before.is_empty() {
        Vec::new()
    } else {
        before.split_inclusive('\n').collect()
    };
    let new_lines: Vec<&str> = if after.is_empty() {
        Vec::new()
    } else {
        after.split_inclusive('\n').collect()
    };

    let ops: Vec<(Op, &str)> = if old_lines.is_empty() || new_lines.is_empty() {
        let (kind, src) = if !old_lines.is_empty() {
            (Op::Delete, &old_lines)
        } else {
            (Op::Insert, &new_lines)
        };
        src.iter()
            .take(MAX_PREVIEW_LINES + 1)
            .map(|&l| (kind, l))
            .collect()
    } else {
        let Some(kinds) = diff_lines_myers_ops(&old_lines, &new_lines) else {
            return Ok(with_encoding(json!({ "kind": "large" }), b_enc, a_enc));
        };
        let (mut oi, mut ni) = (0usize, 0usize);
        kinds
            .into_iter()
            .map(|kind| {
                let line = match kind {
                    Op::Equal => {
                        let s = old_lines[oi];
                        oi += 1;
                        ni += 1;
                        s
                    }
                    Op::Delete => {
                        let s = old_lines[oi];
                        oi += 1;
                        s
                    }
                    Op::Insert => {
                        let s = new_lines[ni];
                        ni += 1;
                        s
                    }
                };
                (kind, line)
            })
            .collect()
    };

    let mut rows: Vec<Value> = Vec::new();
    let (mut left, mut right) = (0usize, 0usize);
    let mut last_change: isize = -4;
    let mut remaining: isize = PREVIEW_CHAR_BUDGET;
    let mut truncated = false;

    for (i, &(op, line)) in ops.iter().enumerate() {
        let a = (op != Op::Insert).then(|| {
            left += 1;
            left
        });
        let b = (op != Op::Delete).then(|| {
            right += 1;
            right
        });
        if op != Op::Equal {
            last_change = i as isize;
        } else if (i as isize) - last_change > 3
            && !ops[i + 1..(i + 4).min(ops.len())]
                .iter()
                .any(|&(next_op, _)| next_op != Op::Equal)
        {
            continue;
        }

        let line_u16 = utf16_len(line);
        if line_u16 > MAX_PREVIEW_LINE_CHARS {
            return Ok(with_encoding(json!({ "kind": "large" }), b_enc, a_enc));
        }
        remaining -= line_u16 as isize;
        if rows.len() >= MAX_PREVIEW_LINES || remaining < 0 {
            truncated = true;
            break;
        }

        let stripped = line
            .strip_suffix("\r\n")
            .or_else(|| line.strip_suffix('\n'))
            .unwrap_or(line);
        rows.push(json!([a, b, stripped]));
        if !line.ends_with('\n') && op != Op::Equal {
            if rows.len() < MAX_PREVIEW_LINES {
                rows.push(json!([Value::Null, Value::Null, ""]));
            } else {
                truncated = true;
            }
        }
    }

    Ok(with_encoding(
        json!({ "kind": "text", "rows": rows, "truncated": truncated, "masked": false }),
        b_enc,
        a_enc,
    ))
}

fn myers_core<T: PartialEq>(mid_old: &[T], mid_new: &[T], max_d: usize) -> Option<Vec<Op>> {
    let (n, m) = (mid_old.len(), mid_new.len());
    let (n_i32, m_i32) = (i32::try_from(n).ok()?, i32::try_from(m).ok()?);
    i32::try_from(max_d).ok()?;
    let v_len = max_d.checked_mul(2)?.checked_add(1)?;

    let offset = max_d as isize;
    let mut v = vec![0i32; v_len];
    let mut trace = Vec::new();
    let mut found_d = None;

    for d in 0..=max_d {
        trace.extend_from_slice(&v[max_d - d..=max_d + d]);
        let d_i = d as isize;
        let mut k = -d_i;
        while k <= d_i {
            let mut x = if d == 0 {
                0
            } else if k == -d_i
                || (k != d_i && v[(offset + k - 1) as usize] < v[(offset + k + 1) as usize])
            {
                v[(offset + k + 1) as usize]
            } else {
                v[(offset + k - 1) as usize] + 1
            };
            let mut y = x - (k as i32);
            while x < n_i32 && y < m_i32 && mid_old[x as usize] == mid_new[y as usize] {
                x += 1;
                y += 1;
            }
            v[(offset + k) as usize] = x;
            if x >= n_i32 && y >= m_i32 {
                found_d = Some(d);
                break;
            }
            k += 2;
        }
        if found_d.is_some() {
            break;
        }
    }

    let found_d = found_d?;
    let mut mid_ops = Vec::with_capacity(n.max(m) + found_d);
    let (mut x, mut y) = (n_i32, m_i32);
    for d in (1..=found_d).rev() {
        let prev = &trace[d * d..d * d + 2 * d + 1];
        let d_i = d as isize;
        let k = (x - y) as isize;
        let prev_k = if k == -d_i
            || (k != d_i && prev[(k - 1 + d_i) as usize] < prev[(k + 1 + d_i) as usize])
        {
            k + 1
        } else {
            k - 1
        };
        let prev_x = prev[(prev_k + d_i) as usize];
        let prev_y = prev_x - (prev_k as i32);
        while x > prev_x && y > prev_y {
            mid_ops.push(Op::Equal);
            x -= 1;
            y -= 1;
        }
        if x == prev_x {
            mid_ops.push(Op::Insert);
            y -= 1;
        } else {
            mid_ops.push(Op::Delete);
            x -= 1;
        }
    }
    while x > 0 && y > 0 {
        mid_ops.push(Op::Equal);
        x -= 1;
        y -= 1;
    }
    mid_ops.reverse();
    Some(mid_ops)
}

fn diff_lines_myers_ops<'a>(old_lines: &[&'a str], new_lines: &[&'a str]) -> Option<Vec<Op>> {
    let min_len = old_lines.len().min(new_lines.len());
    let mut prefix = 0usize;
    while prefix < min_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }
    let max_suffix = (old_lines.len() - prefix).min(new_lines.len() - prefix);
    let mut suffix = 0usize;
    while suffix < max_suffix
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mid_old = &old_lines[prefix..old_lines.len() - suffix];
    let mid_new = &new_lines[prefix..new_lines.len() - suffix];
    let (n, m) = (mid_old.len(), mid_new.len());
    if n + m > DIFF_MAX_LINES {
        return None;
    }
    if n == 0 && m == 0 {
        return Some(vec![Op::Equal; prefix]);
    }
    let max_d = (n + m).min(DIFF_MAX_MYERS_D);
    if n.abs_diff(m) > max_d {
        return None;
    }
    if n == 0 || m == 0 {
        let change = if n == 0 { Op::Insert } else { Op::Delete };
        let mut out = vec![Op::Equal; prefix + n + m + suffix];
        out[prefix..prefix + n + m].fill(change);
        return Some(out);
    }

    let mid_ops = if n + m > 32 {
        let mut ids: HashMap<&'a str, u32> = HashMap::with_capacity((n + m).min(4096));
        let mut next_id = 0u32;
        let mut intern = |slice: &[&'a str]| {
            slice
                .iter()
                .map(|&line| {
                    *ids.entry(line).or_insert_with(|| {
                        let id = next_id;
                        next_id += 1;
                        id
                    })
                })
                .collect::<Vec<_>>()
        };
        let old_ids = intern(mid_old);
        let new_ids = intern(mid_new);
        myers_core(&old_ids, &new_ids, max_d)?
    } else {
        myers_core(mid_old, mid_new, max_d)?
    };

    let mut out = Vec::with_capacity(prefix + mid_ops.len() + suffix);
    out.resize(prefix, Op::Equal);
    out.extend_from_slice(&mid_ops);
    out.resize(out.len() + suffix, Op::Equal);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const FAKE_OID: &str = "0123456789abcdef0123456789abcdef01234567";

    struct TempRepo {
        dir: PathBuf,
    }

    impl TempRepo {
        fn new() -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let base =
                fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
            let dir = base.join(format!("kettu-git-diff-test-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join(".git")).expect("create temp repo");
            Self { dir }
        }

        fn write(&self, rel: &str, bytes: &[u8]) {
            let target = self.dir.join(rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(target, bytes).expect("write file");
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn always_safe(_: &str) -> bool {
        true
    }

    fn ls_blob(path: &str, size: usize) -> String {
        format!("100644 blob {FAKE_OID} {size:>7}\t{path}\0")
    }

    fn attr_unspecified(path: &str) -> String {
        format!("{path}\0filter\0unspecified\0{path}\0working-tree-encoding\0unspecified\0")
    }

    fn mock_head_blob(
        expected_path: &'static str,
        content: &'static str,
    ) -> impl Fn(&Path, &[&str]) -> Result<String, &'static str> {
        move |_root, args| match args {
            ["ls-tree", "-z", "-l", "HEAD", "--", p] if *p == expected_path => {
                Ok(ls_blob(expected_path, content.len()))
            }
            [
                "check-attr",
                "-z",
                "filter",
                "working-tree-encoding",
                "--",
                p,
            ] if *p == expected_path => Ok(attr_unspecified(expected_path)),
            ["cat-file", "--filters", spec]
                if spec.strip_prefix("HEAD:") == Some(expected_path) =>
            {
                Ok(content.to_owned())
            }
            _ => Err(NEEDS_HOST),
        }
    }

    #[test]
    fn tracked_modified_context_crlf_and_no_trailing_newline() {
        let repo = TempRepo::new();
        let old = format!("{}before\n", "a\n".repeat(10));
        let new = format!("{}after\n", "a\n".repeat(10));
        repo.write("src/app.txt", new.as_bytes());
        let file = json!({ "path": "src/app.txt", "oldPath": null, "status": "modified" });

        let out = diff_with(
            &repo.dir,
            &file,
            |_root, args| match args {
                ["ls-tree", "-z", "-l", "HEAD", "--", "src/app.txt"] => {
                    Ok(ls_blob("src/app.txt", old.len()))
                }
                [
                    "check-attr",
                    "-z",
                    "filter",
                    "working-tree-encoding",
                    "--",
                    "src/app.txt",
                ] => Ok(attr_unspecified("src/app.txt")),
                ["cat-file", "--filters", "HEAD:src/app.txt"] => Ok(old.clone()),
                _ => Err(NEEDS_HOST),
            },
            always_safe,
        )
        .expect("modified diff");

        assert_eq!(
            out,
            json!({
                "kind": "text",
                "rows": [
                    [8, 8, "a"],
                    [9, 9, "a"],
                    [10, 10, "a"],
                    [11, null, "before"],
                    [null, 11, "after"],
                ],
                "truncated": false,
                "masked": false,
                "encoding": { "before": "utf-8", "after": "utf-8", "chosen": null },
            })
        );

        repo.write("note.txt", b"keep\r\nnew-no-nl");
        let eof = diff_with(
            &repo.dir,
            &json!({ "path": "note.txt", "oldPath": null, "status": "modified" }),
            mock_head_blob("note.txt", "keep\r\nold-no-nl"),
            always_safe,
        )
        .expect("crlf diff");
        assert_eq!(
            eof["rows"],
            json!([
                [1, 1, "keep"],
                [2, null, "old-no-nl"],
                [null, null, ""],
                [null, 2, "new-no-nl"],
                [null, null, ""],
            ])
        );
    }

    #[test]
    fn untracked_deleted_renamed_utf8_name_and_unborn_head() {
        let repo = TempRepo::new();
        repo.write("empty.txt", b"");
        repo.write("fresh.txt", b"one\ntwo\n");
        repo.write("new.txt", b"same\n");
        repo.write("\u{4e2d}\u{6587}.txt", "hi\n".as_bytes());

        let utf8_name = diff_with(
            &repo.dir,
            &json!({ "path": "\u{4e2d}\u{6587}.txt", "oldPath": null, "status": "untracked" }),
            |_, _| Ok(String::new()),
            always_safe,
        )
        .expect("utf8 filename");
        assert_eq!(utf8_name["rows"], json!([[null, 1, "hi"]]));

        let empty_added = diff_with(
            &repo.dir,
            &json!({ "path": "empty.txt", "oldPath": null, "status": "untracked" }),
            |_, _| Ok(String::new()),
            always_safe,
        )
        .expect("empty added");
        assert_eq!(
            empty_added,
            json!({
                "kind": "emptyAdded",
                "encoding": { "before": null, "after": "utf-8", "chosen": null },
            })
        );

        let unborn = diff_with(
            &repo.dir,
            &json!({ "path": "fresh.txt", "oldPath": null, "status": "untracked" }),
            |_root, args| match args {
                ["ls-tree", "-z", "-l", "HEAD", "--", "fresh.txt"] => Err(NEEDS_HOST),
                [
                    "status",
                    "--porcelain=v2",
                    "--branch",
                    "-z",
                    "--untracked-files=no",
                    "--",
                    "fresh.txt",
                ] => Ok("# branch.oid (initial)\0# branch.head main\0".to_owned()),
                _ => Err(NEEDS_HOST),
            },
            always_safe,
        )
        .expect("unborn untracked");
        assert_eq!(unborn["rows"], json!([[null, 1, "one"], [null, 2, "two"]]));

        let deleted = diff_with(
            &repo.dir,
            &json!({ "path": "gone.txt", "oldPath": null, "status": "deleted" }),
            mock_head_blob("gone.txt", "bye\n"),
            always_safe,
        )
        .expect("deleted");
        assert_eq!(deleted["rows"], json!([[1, null, "bye"]]));
        assert_eq!(
            deleted["encoding"],
            json!({ "before": "utf-8", "after": null, "chosen": null })
        );

        let empty_deleted = diff_with(
            &repo.dir,
            &json!({ "path": "zero.txt", "oldPath": null, "status": "deleted" }),
            |_root, args| match args {
                ["ls-tree", "-z", "-l", "HEAD", "--", "zero.txt"] => Ok(ls_blob("zero.txt", 0)),
                [
                    "check-attr",
                    "-z",
                    "filter",
                    "working-tree-encoding",
                    "--",
                    "zero.txt",
                ] => Ok(attr_unspecified("zero.txt")),
                _ => Err(NEEDS_HOST),
            },
            always_safe,
        )
        .expect("empty deleted");
        assert_eq!(empty_deleted["kind"], "emptyDeleted");

        let renamed_same = diff_with(
            &repo.dir,
            &json!({ "path": "new.txt", "oldPath": "old.txt", "status": "renamed" }),
            mock_head_blob("old.txt", "same\n"),
            always_safe,
        )
        .expect("renamed same");
        assert_eq!(renamed_same["kind"], "renamed");

        repo.write("new.txt", b"changed\n");
        let renamed_edit = diff_with(
            &repo.dir,
            &json!({ "path": "new.txt", "oldPath": "old.txt", "status": "renamed" }),
            mock_head_blob("old.txt", "same\n"),
            always_safe,
        )
        .expect("renamed edit");
        assert_eq!(
            renamed_edit["rows"],
            json!([[1, null, "same"], [null, 1, "changed"]])
        );
    }

    #[test]
    fn delegates_unsafe_paths_encodings_filters_links_and_redaction() {
        let repo = TempRepo::new();
        repo.write("a.txt", b"hello\n");

        for bad in [
            json!({ "path": "../escape.txt", "oldPath": null, "status": "modified" }),
            json!({ "path": "dir/.git/config", "oldPath": null, "status": "modified" }),
            json!({ "path": "CON.txt", "oldPath": null, "status": "untracked" }),
            json!({ "path": "a\\b.txt", "oldPath": null, "status": "modified" }),
            json!({ "path": "a.txt", "oldPath": null, "status": "typechange" }),
            json!({ "path": "a.txt", "oldPath": null, "status": "conflicted" }),
            json!({ "path": "a.txt", "oldPath": "b.txt", "status": "modified" }),
        ] {
            assert_eq!(
                diff_with(&repo.dir, &bad, |_, _| Ok(String::new()), always_safe),
                Err(NEEDS_HOST)
            );
        }

        // UTF-16 BOM and legacy non-UTF-8 bytes delegate to host.
        repo.write("utf16.txt", &[0xff, 0xfe, b'a', 0x00]);
        repo.write("gbk.txt", &[0xd6, 0xd0, b'\n']);
        for name in ["utf16.txt", "gbk.txt"] {
            assert_eq!(
                diff_with(
                    &repo.dir,
                    &json!({ "path": name, "oldPath": null, "status": "untracked" }),
                    |_, _| Ok(String::new()),
                    always_safe,
                ),
                Err(NEEDS_HOST)
            );
        }

        // Symlink in HEAD (mode 120000) delegates to host.
        assert_eq!(
            diff_with(
                &repo.dir,
                &json!({ "path": "a.txt", "oldPath": null, "status": "modified" }),
                |_, _| Ok(format!("120000 blob {FAKE_OID}      10\ta.txt\0")),
                always_safe,
            ),
            Err(NEEDS_HOST)
        );

        // Active filter attribute delegates before cat-file --filters is ever called.
        assert_eq!(
            diff_with(
                &repo.dir,
                &json!({ "path": "a.txt", "oldPath": null, "status": "modified" }),
                |_root, args| match args {
                    ["ls-tree", "-z", "-l", "HEAD", "--", "a.txt"] => Ok(ls_blob("a.txt", 4)),
                    [
                        "check-attr",
                        "-z",
                        "filter",
                        "working-tree-encoding",
                        "--",
                        "a.txt",
                    ] => {
                        Ok(
                            "a.txt\0filter\0lfs\0a.txt\0working-tree-encoding\0unspecified\0"
                                .to_owned(),
                        )
                    }
                    _ => panic!("cat-file must not run when filter attribute is set"),
                },
                always_safe,
            ),
            Err(NEEDS_HOST)
        );

        // Redaction/control safety failure delegates to host.
        repo.write("secret.txt", b"token=secret-value\n");
        assert_eq!(
            diff_with(
                &repo.dir,
                &json!({ "path": "secret.txt", "oldPath": null, "status": "untracked" }),
                |_, _| Ok(String::new()),
                |text| !text.contains("secret-value"),
            ),
            Err(NEEDS_HOST)
        );

        // Symlink on disk delegates to host.
        let target = repo.dir.join("a.txt");
        let link = repo.dir.join("link.txt");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&target, &link).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&target, &link).is_ok();
        if linked {
            assert_eq!(
                diff_with(
                    &repo.dir,
                    &json!({ "path": "link.txt", "oldPath": null, "status": "untracked" }),
                    |_, _| Ok(String::new()),
                    always_safe,
                ),
                Err(NEEDS_HOST)
            );
        }
    }

    #[test]
    fn binary_size_limits_truncation_tree_replace_and_brackets() {
        let repo = TempRepo::new();

        repo.write("bin.dat", &[1, 0, 2, 3]);
        assert_eq!(
            diff_with(
                &repo.dir,
                &json!({ "path": "bin.dat", "oldPath": null, "status": "untracked" }),
                |_, _| Ok(String::new()),
                always_safe,
            )
            .expect("binary"),
            json!({
                "kind": "binary",
                "encoding": { "before": null, "after": null, "chosen": null },
            })
        );

        repo.write("many.txt", "x\n".repeat(220).as_bytes());
        let clipped = diff_with(
            &repo.dir,
            &json!({ "path": "many.txt", "oldPath": null, "status": "untracked" }),
            |_, _| Ok(String::new()),
            always_safe,
        )
        .expect("clipped");
        assert_eq!(clipped["truncated"], true);
        assert_eq!(clipped["rows"].as_array().map(Vec::len), Some(200));

        // Single line > 8192 UTF-16 code units yields kind=large.
        repo.write("wide.txt", format!("{}\n", "z".repeat(8_193)).as_bytes());
        let wide = diff_with(
            &repo.dir,
            &json!({ "path": "wide.txt", "oldPath": null, "status": "untracked" }),
            |_, _| Ok(String::new()),
            always_safe,
        )
        .expect("wide");
        assert_eq!(
            wide,
            json!({
                "kind": "large",
                "encoding": { "before": null, "after": "utf-8", "chosen": null },
            })
        );

        // Two-sided >1 MiB delegates so host runs bounded unified patch fallback.
        let big = vec![b'x'; (DIFF_SIDE_LIMIT as usize) + 16];
        repo.write("big.txt", &big);
        assert_eq!(
            diff_with(
                &repo.dir,
                &json!({ "path": "big.txt", "oldPath": null, "status": "modified" }),
                |_root, args| match args {
                    ["ls-tree", "-z", "-l", "HEAD", "--", "big.txt"] => Ok(ls_blob("big.txt", 10)),
                    _ => Err(NEEDS_HOST),
                },
                always_safe,
            ),
            Err(NEEDS_HOST)
        );
        // Untracked >1 MiB text returns kind=large directly.
        assert_eq!(
            diff_with(
                &repo.dir,
                &json!({ "path": "big.txt", "oldPath": null, "status": "untracked" }),
                |_, _| Ok(String::new()),
                always_safe,
            )
            .expect("untracked big"),
            json!({
                "kind": "large",
                "encoding": { "before": null, "after": null, "chosen": null },
            })
        );

        // Directory in HEAD replaced by regular file on disk.
        repo.write("folder", b"now a file\n");
        let replaced = diff_with(
            &repo.dir,
            &json!({ "path": "folder", "oldPath": null, "status": "added" }),
            |_root, args| match args {
                ["ls-tree", "-z", "-l", "HEAD", "--", "folder"] => {
                    Ok(format!("040000 tree {FAKE_OID}       -\tfolder\0"))
                }
                _ => Err(NEEDS_HOST),
            },
            always_safe,
        )
        .expect("tree replaced");
        assert_eq!(replaced["rows"], json!([[null, 1, "now a file"]]));

        // Bracket path uses `--literal-pathspecs`.
        repo.write("app/[id]/page.tsx", b"export default 2;\n");
        let bracket = diff_with(
            &repo.dir,
            &json!({ "path": "app/[id]/page.tsx", "oldPath": null, "status": "modified" }),
            |_root, args| match args {
                [
                    "--literal-pathspecs",
                    "ls-tree",
                    "-z",
                    "-l",
                    "HEAD",
                    "--",
                    "app/[id]/page.tsx",
                ] => Ok(ls_blob("app/[id]/page.tsx", 18)),
                [
                    "check-attr",
                    "-z",
                    "filter",
                    "working-tree-encoding",
                    "--",
                    "app/[id]/page.tsx",
                ] => Ok(attr_unspecified("app/[id]/page.tsx")),
                ["cat-file", "--filters", "HEAD:app/[id]/page.tsx"] => {
                    Ok("export default 1;\n".to_owned())
                }
                _ => Err(NEEDS_HOST),
            },
            always_safe,
        )
        .expect("bracket path");
        assert_eq!(
            bracket["rows"],
            json!([
                [1, null, "export default 1;"],
                [null, 1, "export default 2;"],
            ])
        );
    }
}
