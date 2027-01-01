//! Native local Git `diff` preview for working-tree and historical commit diffs.
//!
//! Mirrors the `'diff'` wire payload produced by `preview(diff, file)` in
//! `native/desktop/preview/live-git.ts` backed by `readFileDiff` in
//! `src/agent-host/git/details.ts` and `src/agent-host/text-encoding/`.
//!
//! Runs synchronously on a dedicated non-UI host thread. Handles working-tree
//! diffs (`oid: None`), historical commit diffs (`oid: Some(...)`, including
//! root commits, first-parent merge diffs, and renames), binary files,
//! non-UTF-8 detection and explicit encoding overrides, redaction (`masked`),
//! bounded >1 MiB unified patch fallback, and subrepository roots.

mod encoding;
mod myers;
mod patch;

use super::preferences::Preference;
use encoding::{EncodingChoice, PatchSide, TextEncoding};
use myers::{Op, diff_lines_myers_ops};
use patch::{
    DIFF_PATCH_MAX_BYTES, DIFF_PATCH_MAX_LINE_CHARS, MAX_PREVIEW_CHARS, MAX_PREVIEW_LINE_CHARS,
    MAX_PREVIEW_LINES, PREVIEW_CHAR_BUDGET, has_long_patch_line, has_single_section_and_hunk,
    is_binary_git_diff_bytes, preview_patch, utf16_len,
};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

const DIFF_SIDE_LIMIT: u64 = 1024 * 1024;
const LARGE_DISK_BINARY_SNIFF_BYTES: usize = 8 * 1024;
const ENCODING_SAMPLE_BYTES: usize = 64 * 1024;

const MAX_PATH_U16: usize = 4_096;
const MAX_SEGMENT_U16: usize = 255;
const REDACTED: &str = "<redacted>";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const PROJECT_UNAVAILABLE: &str = "project_unavailable";
const REQUEST_FAILED: &str = "request_failed";

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Returns whether `s` is one of the supported WHATWG text encoding labels.
pub(super) fn valid_encoding(s: &str) -> bool {
    encoding::valid_encoding(s)
}

// A missing or unreadable working file still allows an explicit choice for
// historical diffs. A choice that fits the current file can be reconsidered
// after its contents change.
pub(super) fn insisted(root: &Path, name: &str, encoding: &str) -> bool {
    let Ok(RawSide::Bytes(bytes)) =
        validate_repo_root(root).and_then(|root| read_disk_side(&root, name))
    else {
        return true;
    };
    let Some(file) = TextEncoding::parse(encoding) else {
        return true;
    };
    encoding::is_insisted(&bytes, file)
}

/// Computes wire DATA for a single working-tree `'diff'` (`oid: null`) request.
///
/// Kept for existing callers and tests; delegates to [`preview`].
#[cfg(test)]
pub fn diff(root: &Path, file: &Value) -> Result<Value, &'static str> {
    preview(root, file, None, Preference::default())
}

/// Computes wire DATA for a working-tree (`oid: None`) or historical commit
/// (`oid: Some(...)`) diff preview against an authorized repository `root`.
///
/// Callers validate file capability, `oid` capability, repository authorization,
/// and encoding persistence; this function handles decoding, redaction, and
/// wire preview generation for root repositories and subrepositories alike.
pub(super) fn preview(
    root: &Path,
    file: &Value,
    oid: Option<&str>,
    encoding: Preference<'_>,
) -> Result<Value, &'static str> {
    preview_with(
        root,
        file,
        oid,
        encoding,
        super::run,
        super::command::run_bytes,
        super::is_oid,
        super::safe_text,
        super::super::files::redact_log_text,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    Typechange,
    Untracked,
    Conflicted,
}

struct ParsedFile<'a> {
    path: &'a str,
    old_path: Option<&'a str>,
    status: FileStatus,
}

enum RawSide {
    Missing,
    Binary,
    TooLarge,
    Bytes(Vec<u8>),
}

impl RawSide {
    fn is_present(&self) -> bool {
        !matches!(self, Self::Missing)
    }

    fn is_binary(&self) -> bool {
        matches!(self, Self::Binary)
    }

    fn is_too_large(&self) -> bool {
        matches!(self, Self::TooLarge)
    }

    fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(b) => Some(b.as_slice()),
            _ => None,
        }
    }
}

enum TreeEntry {
    Missing,
    Blob { size: u64, is_symlink: bool },
}

#[allow(clippy::too_many_arguments)]
fn preview_with<R, B, O, S, D>(
    root: &Path,
    file: &Value,
    oid: Option<&str>,
    encoding_override: Preference<'_>,
    run_git: R,
    run_git_bytes: B,
    is_oid: O,
    is_safe_text: S,
    redact: D,
) -> Result<Value, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    B: Fn(&Path, &[&str]) -> Result<Vec<u8>, &'static str>,
    O: Fn(&str) -> bool,
    S: Fn(&str) -> bool,
    D: Fn(&str) -> String,
{
    let choice = EncodingChoice {
        file: encoding_override
            .file
            .map(|raw| TextEncoding::parse(raw).ok_or("invalid_request"))
            .transpose()?,
        project: encoding_override.project.and_then(TextEncoding::parse),
        insisted: encoding_override.insisted,
    };

    let parsed = parse_file(file, &is_safe_text)?;
    let old_name = parsed.old_path.unwrap_or(parsed.path);
    let canonical_root = validate_repo_root(root)?;

    let (old_side, new_side, commit_revs): (RawSide, RawSide, Option<(String, String)>) = match oid
    {
        None => {
            let disk_side = read_disk_side(&canonical_root, parsed.path)?;
            if disk_side.is_binary() {
                return Ok(with_encoding(
                    json!({ "kind": "binary" }),
                    None,
                    None,
                    choice.file.map(TextEncoding::as_str),
                ));
            }
            let head_entry =
                probe_head_entry(root, old_name, parsed.path, parsed.status, &run_git)?;
            let head_side = match head_entry {
                TreeEntry::Missing => RawSide::Missing,
                TreeEntry::Blob { size, .. } if size > DIFF_SIDE_LIMIT => RawSide::TooLarge,
                TreeEntry::Blob {
                    size,
                    is_symlink: true,
                } => read_raw_blob(root, "HEAD", old_name, size, &run_git_bytes)?,
                TreeEntry::Blob {
                    size,
                    is_symlink: false,
                } => read_checkout_blob(root, old_name, size, &run_git, &run_git_bytes)?,
            };
            (head_side, disk_side, None)
        }
        Some(raw_oid) => {
            if !is_oid(raw_oid) {
                return Err("invalid_request");
            }
            let (resolved_oid, parent_oid) =
                resolve_commit_parents(root, raw_oid, &run_git, &is_oid)?;
            let old_side = match parent_oid.as_deref() {
                None => RawSide::Missing,
                Some(parent) => read_commit_side(root, parent, old_name, &run_git, &run_git_bytes)?,
            };
            let new_side =
                read_commit_side(root, &resolved_oid, parsed.path, &run_git, &run_git_bytes)?;
            let revs = parent_oid.map(|parent| (parent, resolved_oid));
            (old_side, new_side, revs)
        }
    };

    let decoded = encoding::decode_sides(
        old_side.bytes().unwrap_or(&[]),
        new_side.bytes().unwrap_or(&[]),
        choice,
    );
    let binary = old_side.is_binary()
        || new_side.is_binary()
        || decoded.before.is_none()
        || decoded.after.is_none();
    let too_large = !binary && (old_side.is_too_large() || new_side.is_too_large());

    if too_large && old_side.is_present() && new_side.is_present() {
        return build_large_fallback_preview(
            root,
            &canonical_root,
            &parsed,
            &old_side,
            &new_side,
            commit_revs.as_ref().map(|(p, c)| (p.as_str(), c.as_str())),
            oid.is_none(),
            choice,
            &run_git,
            &run_git_bytes,
            &redact,
        );
    }

    if binary {
        return Ok(with_encoding(
            json!({ "kind": "binary" }),
            None,
            None,
            choice.file.map(TextEncoding::as_str),
        ));
    }
    if too_large {
        return Ok(unread_large());
    }

    let before_dec = old_side.bytes().and(decoded.before.as_ref());
    let after_dec = new_side.bytes().and(decoded.after.as_ref());
    let b_enc = before_dec.map(|d| d.encoding.as_str());
    let a_enc = after_dec.map(|d| d.encoding.as_str());
    let chosen_enc = before_dec
        .and_then(|d| d.chosen)
        .or_else(|| after_dec.and_then(|d| d.chosen))
        .map(TextEncoding::as_str);

    build_text_preview(
        before_dec.map(|d| d.text.as_str()),
        after_dec.map(|d| d.text.as_str()),
        parsed.status,
        b_enc,
        a_enc,
        chosen_enc,
        &redact,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_large_fallback_preview<R, B, D>(
    root: &Path,
    canonical_root: &CanonicalRoot,
    parsed: &ParsedFile<'_>,
    old_side: &RawSide,
    new_side: &RawSide,
    commit_revs: Option<(&str, &str)>,
    is_working_tree: bool,
    choice: EncodingChoice,
    run_git: &R,
    run_git_bytes: &B,
    redact: &D,
) -> Result<Value, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    B: Fn(&Path, &[&str]) -> Result<Vec<u8>, &'static str>,
    D: Fn(&str) -> String,
{
    let old_name = parsed.old_path.unwrap_or(parsed.path);
    let renamed = parsed.old_path.is_some_and(|old| old != parsed.path);

    if is_working_tree {
        check_attr_allows_filters(root, old_name, run_git)?;
        if renamed {
            check_attr_allows_filters(root, parsed.path, run_git)?;
        }
    } else if commit_revs.is_none() {
        return Ok(unread_large());
    }

    let mut args: Vec<&str> = vec![
        "--literal-pathspecs",
        "diff",
        "--no-ext-diff",
        "--no-color",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ];
    if renamed {
        args.push("-C");
    }
    args.push("-U3");
    match commit_revs {
        None => args.push("HEAD"),
        Some((parent, commit)) => {
            args.push(parent);
            args.push(commit);
        }
    }
    args.push("--");
    if let Some(old) = parsed.old_path
        && renamed
    {
        args.push(old);
    }
    args.push(parsed.path);

    let raw_bytes = match run_git_bytes(root, &args) {
        Ok(bytes) if !bytes.is_empty() => bytes,
        _ => return Ok(unread_large()),
    };

    if is_binary_git_diff_bytes(&raw_bytes) {
        return Ok(unread_binary());
    }
    if raw_bytes.len() > DIFF_PATCH_MAX_BYTES {
        return Ok(unread_large());
    }

    let old_rev = commit_revs.map_or("HEAD", |(parent, _)| parent);
    let new_rev = commit_revs.map(|(_, commit)| commit);

    let decoded = encoding::decode_patch(&raw_bytes, choice, |side| match side {
        PatchSide::Before => {
            if let Some(bytes) = old_side.bytes() {
                return Some(bytes[..bytes.len().min(ENCODING_SAMPLE_BYTES)].to_vec());
            }
            read_blob_sample(root, old_rev, old_name, run_git_bytes)
        }
        PatchSide::After => {
            if let Some(bytes) = new_side.bytes() {
                return Some(bytes[..bytes.len().min(ENCODING_SAMPLE_BYTES)].to_vec());
            }
            match new_rev {
                None => read_disk_sample(canonical_root, parsed.path),
                Some(rev) => read_blob_sample(root, rev, parsed.path, run_git_bytes),
            }
        }
    });

    if !has_single_section_and_hunk(&decoded.patch)
        || has_long_patch_line(&decoded.patch, DIFF_PATCH_MAX_LINE_CHARS)
    {
        return Ok(unread_large());
    }

    let payload = preview_patch(&decoded.patch, redact);
    Ok(with_encoding(
        payload,
        Some(decoded.before.as_str()),
        Some(decoded.after.as_str()),
        decoded.chosen.map(TextEncoding::as_str),
    ))
}

fn read_blob_sample<B>(root: &Path, rev: &str, path: &str, run_git_bytes: &B) -> Option<Vec<u8>>
where
    B: Fn(&Path, &[&str]) -> Result<Vec<u8>, &'static str>,
{
    let spec = format!("{rev}:{path}");
    let mut bytes = run_git_bytes(root, &["cat-file", "blob", &spec]).ok()?;
    bytes.truncate(ENCODING_SAMPLE_BYTES);
    Some(bytes)
}

fn parse_file<'a, S>(file: &'a Value, is_safe_text: &S) -> Result<ParsedFile<'a>, &'static str>
where
    S: Fn(&str) -> bool,
{
    let obj = file.as_object().ok_or("invalid_request")?;
    let path = obj
        .get("path")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if !is_valid_rel_path(path, is_safe_text) {
        return Err("invalid_request");
    }
    let old_path = match obj.get("oldPath") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if is_valid_rel_path(s, is_safe_text) => Some(s.as_str()),
        Some(_) => return Err("invalid_request"),
    };
    let status = match obj.get("status").and_then(Value::as_str) {
        Some("added") => FileStatus::Added,
        Some("modified") => FileStatus::Modified,
        Some("deleted") => FileStatus::Deleted,
        Some("renamed") => FileStatus::Renamed,
        Some("copied") => FileStatus::Copied,
        Some("typechange") => FileStatus::Typechange,
        Some("untracked") => FileStatus::Untracked,
        Some("conflicted") => FileStatus::Conflicted,
        _ => return Err("invalid_request"),
    };
    if old_path.is_some() && !matches!(status, FileStatus::Renamed | FileStatus::Copied) {
        return Err("invalid_request");
    }
    Ok(ParsedFile {
        path,
        old_path,
        status,
    })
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
    let raw = root.to_str().ok_or(OPERATION_RESTRICTED)?;
    if raw.is_empty() || raw.contains('\0') || !root.is_absolute() {
        return Err(OPERATION_RESTRICTED);
    }
    if cfg!(windows) {
        if raw.starts_with(r"\\.\") || raw.starts_with(r"\??\") {
            return Err(OPERATION_RESTRICTED);
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\")
            && rest.len() >= 5
            && rest.as_bytes()[..5].eq_ignore_ascii_case(b"pipe\\")
        {
            return Err(OPERATION_RESTRICTED);
        }
    }
    let raw_meta = fs::symlink_metadata(root).map_err(|err| {
        if is_gone_error(&err) {
            PROJECT_UNAVAILABLE
        } else {
            REQUEST_FAILED
        }
    })?;
    if !raw_meta.is_dir() || is_symlink_or_reparse(&raw_meta) {
        return Err(OPERATION_RESTRICTED);
    }
    let canonical = fs::canonicalize(root).map_err(|err| {
        if is_gone_error(&err) {
            PROJECT_UNAVAILABLE
        } else {
            REQUEST_FAILED
        }
    })?;
    let meta = fs::symlink_metadata(&canonical).map_err(|_| REQUEST_FAILED)?;
    if !meta.is_dir() || is_symlink_or_reparse(&meta) {
        return Err(OPERATION_RESTRICTED);
    }
    // Accept both standard `.git` directories and worktree/submodule `.git` gitfiles.
    let git_meta =
        fs::symlink_metadata(canonical.join(".git")).map_err(|_| OPERATION_RESTRICTED)?;
    if is_symlink_or_reparse(&git_meta) || (!git_meta.is_dir() && !git_meta.is_file()) {
        return Err(OPERATION_RESTRICTED);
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

fn read_symlink_target_bytes(path: &Path) -> Result<RawSide, &'static str> {
    let target = fs::read_link(path).map_err(|_| REQUEST_FAILED)?;
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        target.as_os_str().as_bytes().to_vec()
    };
    #[cfg(not(unix))]
    let bytes = target.to_string_lossy().into_owned().into_bytes();
    if bytes.len() as u64 > DIFF_SIDE_LIMIT {
        return Ok(RawSide::TooLarge);
    }
    Ok(RawSide::Bytes(bytes))
}

type Leaf<'a> = (PathBuf, Vec<&'a str>, fs::Metadata);

fn walk_to_leaf<'a>(root: &CanonicalRoot, rel: &'a str) -> Result<Option<Leaf<'a>>, &'static str> {
    let segments: Vec<&str> = rel.split('/').collect();
    let mut current = root.path.clone();

    for (idx, seg) in segments.iter().enumerate() {
        current.push(seg);
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(err) if is_gone_error(&err) => return Ok(None),
            Err(_) => return Err(REQUEST_FAILED),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != root.dev {
                return Err(OPERATION_RESTRICTED);
            }
        }
        if idx + 1 < segments.len() {
            if is_symlink_or_reparse(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            if meta.is_dir() {
                continue;
            }
            // Parent folder was replaced by a regular file; child does not exist.
            return if meta.is_file() {
                Ok(None)
            } else {
                Err(OPERATION_RESTRICTED)
            };
        }
        return Ok(Some((current, segments, meta)));
    }
    Err(REQUEST_FAILED)
}

fn read_disk_side(root: &CanonicalRoot, rel: &str) -> Result<RawSide, &'static str> {
    let Some((current, segments, meta)) = walk_to_leaf(root, rel)? else {
        return Ok(RawSide::Missing);
    };
    if meta.file_type().is_symlink() {
        // Git stores a symlink's target string directly and never follows the link.
        return read_symlink_target_bytes(&current);
    }
    if is_symlink_or_reparse(&meta) {
        return Err(OPERATION_RESTRICTED);
    }
    if meta.is_dir() {
        return Ok(RawSide::Missing);
    }
    if !meta.is_file() {
        return Err(OPERATION_RESTRICTED);
    }
    read_regular_file(root, &current, &segments, &meta)
}

fn read_disk_sample(root: &CanonicalRoot, rel: &str) -> Option<Vec<u8>> {
    let (current, segments, meta) = walk_to_leaf(root, rel).ok()??;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return None;
    }
    let canonical = fs::canonicalize(&current).ok()?;
    if !verify_confined_segments(&root.path, &canonical, &segments) {
        return None;
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(&canonical).ok()?;
    let post = file.metadata().ok()?;
    if is_symlink_or_reparse(&post) || !post.is_file() {
        return None;
    }
    let mut out = Vec::with_capacity(ENCODING_SAMPLE_BYTES.min(post.len() as usize));
    file.take(ENCODING_SAMPLE_BYTES as u64)
        .read_to_end(&mut out)
        .ok()?;
    Some(out)
}

fn read_regular_file(
    root: &CanonicalRoot,
    current: &Path,
    segments: &[&str],
    pre: &fs::Metadata,
) -> Result<RawSide, &'static str> {
    let canonical = fs::canonicalize(current).map_err(|_| REQUEST_FAILED)?;
    if !verify_confined_segments(&root.path, &canonical, segments) {
        return Err(OPERATION_RESTRICTED);
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = match opts.open(&canonical) {
        Ok(file) => file,
        Err(err) if is_gone_error(&err) => return Ok(RawSide::Missing),
        Err(_) => return Err(REQUEST_FAILED),
    };
    let post = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if is_symlink_or_reparse(&post) || !post.is_file() {
        return Err(OPERATION_RESTRICTED);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if post.dev() != pre.dev() || post.ino() != pre.ino() || post.nlink() > 1 {
            return Err(OPERATION_RESTRICTED);
        }
    }
    #[cfg(not(unix))]
    let _ = pre;

    if post.len() > DIFF_SIDE_LIMIT {
        let mut probe = Vec::with_capacity(LARGE_DISK_BINARY_SNIFF_BYTES);
        file.take(LARGE_DISK_BINARY_SNIFF_BYTES as u64)
            .read_to_end(&mut probe)
            .map_err(|_| REQUEST_FAILED)?;
        return Ok(classify_large_probe(&probe));
    }

    let mut bytes = Vec::with_capacity((post.len() as usize).min(64 * 1024));
    file.take(DIFF_SIDE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if (bytes.len() as u64) > DIFF_SIDE_LIMIT {
        return Ok(classify_large_probe(
            &bytes[..bytes.len().min(LARGE_DISK_BINARY_SNIFF_BYTES)],
        ));
    }
    Ok(RawSide::Bytes(bytes))
}

fn classify_large_probe(probe: &[u8]) -> RawSide {
    if memchr::memchr(0, probe).is_some() {
        RawSide::Binary
    } else {
        RawSide::TooLarge
    }
}

fn resolve_commit_parents<R, O>(
    root: &Path,
    oid: &str,
    run_git: &R,
    is_oid: &O,
) -> Result<(String, Option<String>), &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    O: Fn(&str) -> bool,
{
    let out = run_git(root, &["rev-list", "--parents", "-n", "1", oid, "--"])?;
    let trimmed = out.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() || trimmed.contains(['\r', '\n']) {
        return Err(REQUEST_FAILED);
    }
    let mut parts = trimmed.split_ascii_whitespace();
    let commit = parts.next().ok_or(REQUEST_FAILED)?;
    if !is_oid(commit) || !commit.eq_ignore_ascii_case(oid) {
        return Err(REQUEST_FAILED);
    }
    let mut first_parent = None;
    for parent in parts {
        if !is_oid(parent) {
            return Err(REQUEST_FAILED);
        }
        if first_parent.is_none() {
            first_parent = Some(parent.to_owned());
        }
    }
    Ok((commit.to_owned(), first_parent))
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

fn probe_tree_entry<R>(
    root: &Path,
    rev: &str,
    path: &str,
    run_git: &R,
) -> Result<TreeEntry, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    let output = run_with_pathspec(root, path, &["ls-tree", "-z", "-l", rev], run_git)?;
    parse_ls_tree_entry(&output, path)
}

fn probe_head_entry<R>(
    root: &Path,
    old_name: &str,
    path: &str,
    status: FileStatus,
    run_git: &R,
) -> Result<TreeEntry, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    match probe_tree_entry(root, "HEAD", old_name, run_git) {
        Ok(entry) => Ok(entry),
        Err(err) if matches!(status, FileStatus::Added | FileStatus::Untracked) => {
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
                Ok(TreeEntry::Missing)
            } else {
                Err(err)
            }
        }
        Err(err) => Err(err),
    }
}

fn parse_ls_tree_entry(output: &str, expected_path: &str) -> Result<TreeEntry, &'static str> {
    if output.is_empty() {
        return Ok(TreeEntry::Missing);
    }
    let record = output.strip_suffix('\0').ok_or(REQUEST_FAILED)?;
    if record.contains('\0') {
        return Err(REQUEST_FAILED);
    }
    let (meta, entry_path) = record.split_once('\t').ok_or(REQUEST_FAILED)?;
    if entry_path != expected_path {
        return Err(REQUEST_FAILED);
    }
    let mut parts = meta.split_ascii_whitespace();
    let (Some(mode), Some(obj_type), Some(oid), Some(size_str), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(REQUEST_FAILED);
    };
    if !(oid.len() == 40 || oid.len() == 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(REQUEST_FAILED);
    }
    if obj_type != "blob" {
        return Ok(TreeEntry::Missing);
    }
    let is_symlink = mode == "120000";
    let is_regular = mode.len() == 6
        && mode.starts_with("100")
        && mode.bytes().all(|b| matches!(b, b'0'..=b'7'));
    if (!is_symlink && !is_regular)
        || size_str.is_empty()
        || !size_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(REQUEST_FAILED);
    }
    let size = size_str.parse::<u64>().map_err(|_| REQUEST_FAILED)?;
    Ok(TreeEntry::Blob { size, is_symlink })
}

fn check_attr_allows_filters<R>(root: &Path, path: &str, run_git: &R) -> Result<bool, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    // Refuse external smudge filters before invoking `--filters` or working-tree `git diff`.
    let attr_out = run_git(
        root,
        &[
            "check-attr",
            "-z",
            "filter",
            "working-tree-encoding",
            "--",
            path,
        ],
    )?;
    let fields: Vec<&str> = attr_out
        .strip_suffix('\0')
        .ok_or(REQUEST_FAILED)?
        .split('\0')
        .collect();
    if fields.len() != 6
        || fields[0] != path
        || fields[1] != "filter"
        || fields[3] != path
        || fields[4] != "working-tree-encoding"
    {
        return Err(REQUEST_FAILED);
    }
    if !matches!(fields[2], "unspecified" | "unset" | "lfs") {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(!matches!(fields[5], "unspecified" | "unset"))
}

fn read_checkout_blob<R, B>(
    root: &Path,
    old_name: &str,
    size: u64,
    run_git: &R,
    run_git_bytes: &B,
) -> Result<RawSide, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    B: Fn(&Path, &[&str]) -> Result<Vec<u8>, &'static str>,
{
    let has_wte = check_attr_allows_filters(root, old_name, run_git)?;
    if size == 0 && !has_wte {
        return Ok(RawSide::Bytes(Vec::new()));
    }
    let spec = format!("HEAD:{old_name}");
    let bytes = run_git_bytes(root, &["cat-file", "--filters", &spec])?;
    Ok(RawSide::Bytes(bytes))
}

fn read_raw_blob<B>(
    root: &Path,
    rev: &str,
    path: &str,
    size: u64,
    run_git_bytes: &B,
) -> Result<RawSide, &'static str>
where
    B: Fn(&Path, &[&str]) -> Result<Vec<u8>, &'static str>,
{
    if size == 0 {
        return Ok(RawSide::Bytes(Vec::new()));
    }
    let spec = format!("{rev}:{path}");
    let bytes = run_git_bytes(root, &["cat-file", "blob", &spec])?;
    Ok(RawSide::Bytes(bytes))
}

fn read_commit_side<R, B>(
    root: &Path,
    rev: &str,
    path: &str,
    run_git: &R,
    run_git_bytes: &B,
) -> Result<RawSide, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    B: Fn(&Path, &[&str]) -> Result<Vec<u8>, &'static str>,
{
    match probe_tree_entry(root, rev, path, run_git)? {
        TreeEntry::Missing => Ok(RawSide::Missing),
        TreeEntry::Blob { size, .. } if size > DIFF_SIDE_LIMIT => Ok(RawSide::TooLarge),
        TreeEntry::Blob { size, .. } => read_raw_blob(root, rev, path, size, run_git_bytes),
    }
}

fn with_encoding(
    mut payload: Value,
    before: Option<&str>,
    after: Option<&str>,
    chosen: Option<&str>,
) -> Value {
    if let Value::Object(ref mut map) = payload {
        map.insert(
            "encoding".to_owned(),
            json!({ "before": before, "after": after, "chosen": chosen }),
        );
    }
    payload
}

fn unread_large() -> Value {
    with_encoding(json!({ "kind": "large" }), None, None, None)
}

fn unread_binary() -> Value {
    with_encoding(json!({ "kind": "binary" }), None, None, None)
}

fn build_text_preview<D>(
    old_text: Option<&str>,
    new_text: Option<&str>,
    status: FileStatus,
    b_enc: Option<&str>,
    a_enc: Option<&str>,
    chosen_enc: Option<&str>,
    redact: &D,
) -> Result<Value, &'static str>
where
    D: Fn(&str) -> String,
{
    if old_text == new_text && status == FileStatus::Renamed {
        return Ok(with_encoding(
            json!({ "kind": "renamed" }),
            b_enc,
            a_enc,
            chosen_enc,
        ));
    }
    if old_text.is_none() && new_text == Some("") {
        return Ok(with_encoding(
            json!({ "kind": "emptyAdded" }),
            b_enc,
            a_enc,
            chosen_enc,
        ));
    }
    if old_text == Some("") && new_text.is_none() {
        return Ok(with_encoding(
            json!({ "kind": "emptyDeleted" }),
            b_enc,
            a_enc,
            chosen_enc,
        ));
    }
    if old_text == new_text {
        return Ok(with_encoding(
            json!({ "kind": "same" }),
            b_enc,
            a_enc,
            chosen_enc,
        ));
    }

    let total_u16 = old_text
        .map_or(0, utf16_len)
        .saturating_add(new_text.map_or(0, utf16_len));
    if total_u16 > MAX_PREVIEW_CHARS {
        return Ok(with_encoding(
            json!({ "kind": "large" }),
            b_enc,
            a_enc,
            chosen_enc,
        ));
    }

    // Redact whole sides before line splitting so multi-line keys never leak fragments.
    let raw_before = old_text.unwrap_or("");
    let raw_after = new_text.unwrap_or("");
    let before = redact(raw_before);
    let after = redact(raw_after);
    let masked = before != raw_before || after != raw_after;
    if before == after {
        return Ok(with_encoding(
            json!({ "kind": "masked" }),
            b_enc,
            a_enc,
            chosen_enc,
        ));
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
            return Ok(with_encoding(
                json!({ "kind": "large" }),
                b_enc,
                a_enc,
                chosen_enc,
            ));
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
            return Ok(with_encoding(
                json!({ "kind": "large" }),
                b_enc,
                a_enc,
                chosen_enc,
            ));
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
        json!({ "kind": "text", "rows": rows, "truncated": truncated, "masked": masked }),
        b_enc,
        a_enc,
        chosen_enc,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const FAKE_OID: &str = "0123456789abcdef0123456789abcdef01234567";
    const PARENT_OID: &str = "1111111111111111111111111111111111111111";
    const MERGE_SECOND_PARENT: &str = "2222222222222222222222222222222222222222";
    const COMMIT_OID: &str = "3333333333333333333333333333333333333333";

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

    fn no_redact(s: &str) -> String {
        s.to_owned()
    }

    fn is_hex_oid(s: &str) -> bool {
        (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
    }

    fn ls_blob(path: &str, size: usize) -> String {
        format!("100644 blob {FAKE_OID} {size:>7}\t{path}\0")
    }

    fn attr_unspecified(path: &str) -> String {
        format!("{path}\0filter\0unspecified\0{path}\0working-tree-encoding\0unspecified\0")
    }

    fn run_wt_mock<R, B>(
        root: &Path,
        file: &Value,
        encoding: Option<&str>,
        run_git: R,
        run_git_bytes: B,
    ) -> Result<Value, &'static str>
    where
        R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
        B: Fn(&Path, &[&str]) -> Result<Vec<u8>, &'static str>,
    {
        preview_with(
            root,
            file,
            None,
            Preference {
                file: encoding,
                project: None,
                insisted: true,
            },
            run_git,
            run_git_bytes,
            is_hex_oid,
            always_safe,
            no_redact,
        )
    }

    #[test]
    fn tracked_modified_context_crlf_and_no_trailing_newline() {
        let repo = TempRepo::new();
        let old = format!("{}before\n", "a\n".repeat(10));
        let new = format!("{}after\n", "a\n".repeat(10));
        repo.write("src/app.txt", new.as_bytes());
        let file = json!({ "path": "src/app.txt", "oldPath": null, "status": "modified" });

        let out = run_wt_mock(
            &repo.dir,
            &file,
            None,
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
                _ => Err(REQUEST_FAILED),
            },
            |_root, args| match args {
                ["cat-file", "--filters", "HEAD:src/app.txt"] => Ok(old.as_bytes().to_vec()),
                _ => Err(REQUEST_FAILED),
            },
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
        let eof = run_wt_mock(
            &repo.dir,
            &json!({ "path": "note.txt", "oldPath": null, "status": "modified" }),
            None,
            |_root, args| match args {
                ["ls-tree", "-z", "-l", "HEAD", "--", "note.txt"] => Ok(ls_blob("note.txt", 15)),
                [
                    "check-attr",
                    "-z",
                    "filter",
                    "working-tree-encoding",
                    "--",
                    "note.txt",
                ] => Ok(attr_unspecified("note.txt")),
                _ => Err(REQUEST_FAILED),
            },
            |_root, args| match args {
                ["cat-file", "--filters", "HEAD:note.txt"] => Ok(b"keep\r\nold-no-nl".to_vec()),
                _ => Err(REQUEST_FAILED),
            },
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

        let utf8_name = run_wt_mock(
            &repo.dir,
            &json!({ "path": "\u{4e2d}\u{6587}.txt", "oldPath": null, "status": "untracked" }),
            None,
            |_, _| Ok(String::new()),
            |_, _| Err(REQUEST_FAILED),
        )
        .expect("utf8 filename");
        assert_eq!(utf8_name["rows"], json!([[null, 1, "hi"]]));

        let empty_added = run_wt_mock(
            &repo.dir,
            &json!({ "path": "empty.txt", "oldPath": null, "status": "untracked" }),
            None,
            |_, _| Ok(String::new()),
            |_, _| Err(REQUEST_FAILED),
        )
        .expect("empty added");
        assert_eq!(
            empty_added,
            json!({
                "kind": "emptyAdded",
                "encoding": { "before": null, "after": "utf-8", "chosen": null },
            })
        );

        let unborn = run_wt_mock(
            &repo.dir,
            &json!({ "path": "fresh.txt", "oldPath": null, "status": "untracked" }),
            None,
            |_root, args| match args {
                ["ls-tree", "-z", "-l", "HEAD", "--", "fresh.txt"] => Err(REQUEST_FAILED),
                [
                    "status",
                    "--porcelain=v2",
                    "--branch",
                    "-z",
                    "--untracked-files=no",
                    "--",
                    "fresh.txt",
                ] => Ok("# branch.oid (initial)\0# branch.head main\0".to_owned()),
                _ => Err(REQUEST_FAILED),
            },
            |_, _| Err(REQUEST_FAILED),
        )
        .expect("unborn untracked");
        assert_eq!(unborn["rows"], json!([[null, 1, "one"], [null, 2, "two"]]));

        let deleted = run_wt_mock(
            &repo.dir,
            &json!({ "path": "gone.txt", "oldPath": null, "status": "deleted" }),
            None,
            |_root, args| match args {
                ["ls-tree", "-z", "-l", "HEAD", "--", "gone.txt"] => Ok(ls_blob("gone.txt", 4)),
                [
                    "check-attr",
                    "-z",
                    "filter",
                    "working-tree-encoding",
                    "--",
                    "gone.txt",
                ] => Ok(attr_unspecified("gone.txt")),
                _ => Err(REQUEST_FAILED),
            },
            |_root, args| match args {
                ["cat-file", "--filters", "HEAD:gone.txt"] => Ok(b"bye\n".to_vec()),
                _ => Err(REQUEST_FAILED),
            },
        )
        .expect("deleted");
        assert_eq!(deleted["rows"], json!([[1, null, "bye"]]));
        assert_eq!(
            deleted["encoding"],
            json!({ "before": "utf-8", "after": null, "chosen": null })
        );

        let renamed_same = run_wt_mock(
            &repo.dir,
            &json!({ "path": "new.txt", "oldPath": "old.txt", "status": "renamed" }),
            None,
            |_root, args| match args {
                ["ls-tree", "-z", "-l", "HEAD", "--", "old.txt"] => Ok(ls_blob("old.txt", 5)),
                [
                    "check-attr",
                    "-z",
                    "filter",
                    "working-tree-encoding",
                    "--",
                    "old.txt",
                ] => Ok(attr_unspecified("old.txt")),
                _ => Err(REQUEST_FAILED),
            },
            |_root, args| match args {
                ["cat-file", "--filters", "HEAD:old.txt"] => Ok(b"same\n".to_vec()),
                _ => Err(REQUEST_FAILED),
            },
        )
        .expect("renamed same");
        assert_eq!(renamed_same["kind"], "renamed");
    }

    #[test]
    fn historical_commit_handles_root_merge_rename_and_non_blob() {
        let repo = TempRepo::new();

        // Root commit (0 parents): old side is missing.
        let root_out = preview_with(
            &repo.dir,
            &json!({ "path": "init.txt", "oldPath": null, "status": "added" }),
            Some(COMMIT_OID),
            Preference::default(),
            |_root, args| match args {
                ["rev-list", "--parents", "-n", "1", oid, "--"] if *oid == COMMIT_OID => {
                    Ok(format!("{COMMIT_OID}\n"))
                }
                ["ls-tree", "-z", "-l", oid, "--", "init.txt"] if *oid == COMMIT_OID => {
                    Ok(ls_blob("init.txt", 6))
                }
                _ => Err(REQUEST_FAILED),
            },
            |_root, args| match args {
                ["cat-file", "blob", spec] if *spec == format!("{COMMIT_OID}:init.txt") => {
                    Ok(b"hello\n".to_vec())
                }
                _ => Err(REQUEST_FAILED),
            },
            is_hex_oid,
            always_safe,
            no_redact,
        )
        .expect("root commit diff");
        assert_eq!(root_out["kind"], "text");
        assert_eq!(root_out["rows"], json!([[null, 1, "hello"]]));
        assert_eq!(
            root_out["encoding"],
            json!({ "before": null, "after": "utf-8", "chosen": null })
        );

        // Merge commit compares against first parent only and supports rename + symlink blobs.
        let merge_rename = preview_with(
            &repo.dir,
            &json!({ "path": "dst.txt", "oldPath": "src.txt", "status": "renamed" }),
            Some(COMMIT_OID),
            Preference::default(),
            |_root, args| match args {
                ["rev-list", "--parents", "-n", "1", oid, "--"] if *oid == COMMIT_OID => {
                    Ok(format!("{COMMIT_OID} {PARENT_OID} {MERGE_SECOND_PARENT}\n"))
                }
                ["ls-tree", "-z", "-l", p, "--", "src.txt"] if *p == PARENT_OID => {
                    Ok(ls_blob("src.txt", 4))
                }
                ["ls-tree", "-z", "-l", c, "--", "dst.txt"] if *c == COMMIT_OID => {
                    Ok(ls_blob("dst.txt", 4))
                }
                _ => Err(REQUEST_FAILED),
            },
            |_root, args| match args {
                ["cat-file", "blob", spec] if *spec == format!("{PARENT_OID}:src.txt") => {
                    Ok(b"old\n".to_vec())
                }
                ["cat-file", "blob", spec] if *spec == format!("{COMMIT_OID}:dst.txt") => {
                    Ok(b"new\n".to_vec())
                }
                _ => Err(REQUEST_FAILED),
            },
            is_hex_oid,
            always_safe,
            no_redact,
        )
        .expect("merge commit rename diff");
        assert_eq!(
            merge_rename["rows"],
            json!([[1, null, "old"], [null, 1, "new"]])
        );

        // Gitlink (160000 commit) replaced by regular file treats parent gitlink as absent.
        let gitlink_replaced = preview_with(
            &repo.dir,
            &json!({ "path": "sub", "oldPath": null, "status": "added" }),
            Some(COMMIT_OID),
            Preference::default(),
            |_root, args| match args {
                ["rev-list", "--parents", "-n", "1", oid, "--"] if *oid == COMMIT_OID => {
                    Ok(format!("{COMMIT_OID} {PARENT_OID}\n"))
                }
                ["ls-tree", "-z", "-l", p, "--", "sub"] if *p == PARENT_OID => {
                    Ok(format!("160000 commit {FAKE_OID}       -\tsub\0"))
                }
                ["ls-tree", "-z", "-l", c, "--", "sub"] if *c == COMMIT_OID => {
                    Ok(ls_blob("sub", 5))
                }
                _ => Err(REQUEST_FAILED),
            },
            |_root, args| match args {
                ["cat-file", "blob", spec] if *spec == format!("{COMMIT_OID}:sub") => {
                    Ok(b"file\n".to_vec())
                }
                _ => Err(REQUEST_FAILED),
            },
            is_hex_oid,
            always_safe,
            no_redact,
        )
        .expect("gitlink replaced");
        assert_eq!(gitlink_replaced["rows"], json!([[null, 1, "file"]]));

        // Symlink blob (120000) in commit reads target bytes safely.
        let symlink_commit = preview_with(
            &repo.dir,
            &json!({ "path": "link.txt", "oldPath": null, "status": "added" }),
            Some(COMMIT_OID),
            Preference::default(),
            |_root, args| match args {
                ["rev-list", "--parents", "-n", "1", oid, "--"] if *oid == COMMIT_OID => {
                    Ok(format!("{COMMIT_OID} {PARENT_OID}\n"))
                }
                ["ls-tree", "-z", "-l", p, "--", "link.txt"] if *p == PARENT_OID => {
                    Ok(String::new())
                }
                ["ls-tree", "-z", "-l", c, "--", "link.txt"] if *c == COMMIT_OID => {
                    Ok(format!("120000 blob {FAKE_OID}       8\tlink.txt\0"))
                }
                _ => Err(REQUEST_FAILED),
            },
            |_root, args| match args {
                ["cat-file", "blob", spec] if *spec == format!("{COMMIT_OID}:link.txt") => {
                    Ok(b"keep.txt".to_vec())
                }
                _ => Err(REQUEST_FAILED),
            },
            is_hex_oid,
            always_safe,
            no_redact,
        )
        .expect("commit symlink");
        assert_eq!(
            symlink_commit["rows"],
            json!([[null, 1, "keep.txt"], [null, null, ""]])
        );
    }

    #[test]
    fn handles_non_utf8_encoding_override_binary_redaction_and_invalid_inputs() {
        let repo = TempRepo::new();

        // Auto-detected GB18030 file and UTF-16LE BOM file work natively.
        let gbk_text = "// \u{521d}\u{59cb}\u{5316}\u{6570}\u{636e}\u{5e93}\u{8fde}\u{63a5}\u{ff0c}\u{5931}\u{8d25}\u{65f6}\u{8fd4}\u{56de}\u{9519}\u{8bef}\u{4fe1}\u{606f}\n";
        let (gbk_bytes, _, _) = encoding_rs::GB18030.encode(gbk_text);
        repo.write("gbk.txt", &gbk_bytes);
        let gbk_out = run_wt_mock(
            &repo.dir,
            &json!({ "path": "gbk.txt", "oldPath": null, "status": "untracked" }),
            None,
            |_, _| Ok(String::new()),
            |_, _| Err(REQUEST_FAILED),
        )
        .expect("gbk auto");
        assert_eq!(gbk_out["kind"], "text");
        assert_eq!(gbk_out["rows"][0][2], gbk_text.trim_end_matches('\n'));
        assert_eq!(
            gbk_out["encoding"],
            json!({ "before": null, "after": "gb18030", "chosen": null })
        );

        let mut utf16_bytes = vec![0xff, 0xfe];
        for unit in "hello\n".encode_utf16() {
            utf16_bytes.extend_from_slice(&unit.to_le_bytes());
        }
        repo.write("utf16.txt", &utf16_bytes);
        let utf16_out = run_wt_mock(
            &repo.dir,
            &json!({ "path": "utf16.txt", "oldPath": null, "status": "untracked" }),
            None,
            |_, _| Ok(String::new()),
            |_, _| Err(REQUEST_FAILED),
        )
        .expect("utf16 bom");
        assert_eq!(utf16_out["rows"], json!([[null, 1, "hello"]]));
        assert_eq!(
            utf16_out["encoding"],
            json!({ "before": null, "after": "utf-16le", "chosen": null })
        );

        // Explicit encoding override decodes short legacy bytes and preserves `chosen`.
        let (short_gbk, _, _) = encoding_rs::GB18030.encode("\u{4e2d}\n");
        repo.write("short.txt", &short_gbk);
        let forced = run_wt_mock(
            &repo.dir,
            &json!({ "path": "short.txt", "oldPath": null, "status": "untracked" }),
            Some("gb18030"),
            |_, _| Ok(String::new()),
            |_, _| Err(REQUEST_FAILED),
        )
        .expect("encoding override");
        assert_eq!(forced["rows"], json!([[null, 1, "\u{4e2d}"]]));
        assert_eq!(
            forced["encoding"],
            json!({ "before": null, "after": "gb18030", "chosen": "gb18030" })
        );

        // Binary with encoding override keeps chosen in encoding payload.
        repo.write("bin.dat", &[1, 0, 2, 3]);
        let bin = run_wt_mock(
            &repo.dir,
            &json!({ "path": "bin.dat", "oldPath": null, "status": "untracked" }),
            Some("gb18030"),
            |_, _| Ok(String::new()),
            |_, _| Err(REQUEST_FAILED),
        )
        .expect("binary");
        assert_eq!(
            bin,
            json!({
                "kind": "binary",
                "encoding": { "before": null, "after": null, "chosen": "gb18030" },
            })
        );

        // Redaction masks secrets in place and returns `kind: "masked"` when only secret differs.
        repo.write("secret.env", b"token=new-secret\n");
        let masked_only = preview_with(
            &repo.dir,
            &json!({ "path": "secret.env", "oldPath": null, "status": "modified" }),
            None,
            Preference::default(),
            |_root, args| match args {
                ["ls-tree", "-z", "-l", "HEAD", "--", "secret.env"] => {
                    Ok(ls_blob("secret.env", 17))
                }
                [
                    "check-attr",
                    "-z",
                    "filter",
                    "working-tree-encoding",
                    "--",
                    "secret.env",
                ] => Ok(attr_unspecified("secret.env")),
                _ => Err(REQUEST_FAILED),
            },
            |_root, args| match args {
                ["cat-file", "--filters", "HEAD:secret.env"] => Ok(b"token=old-secret\n".to_vec()),
                _ => Err(REQUEST_FAILED),
            },
            is_hex_oid,
            always_safe,
            |s| {
                s.replace("old-secret", "<redacted>")
                    .replace("new-secret", "<redacted>")
            },
        )
        .expect("masked only");
        assert_eq!(masked_only["kind"], "masked");

        // Invalid paths, invalid status/oldPath combos, invalid oid, and invalid encoding fail closed.
        for bad in [
            json!({ "path": "../escape.txt", "oldPath": null, "status": "modified" }),
            json!({ "path": "dir/.git/config", "oldPath": null, "status": "modified" }),
            json!({ "path": "CON.txt", "oldPath": null, "status": "untracked" }),
            json!({ "path": "a\\b.txt", "oldPath": null, "status": "modified" }),
            json!({ "path": "a.txt", "oldPath": "b.txt", "status": "modified" }),
        ] {
            assert_eq!(
                run_wt_mock(
                    &repo.dir,
                    &bad,
                    None,
                    |_, _| Ok(String::new()),
                    |_, _| Err(REQUEST_FAILED),
                ),
                Err("invalid_request")
            );
        }
        assert_eq!(
            preview_with(
                &repo.dir,
                &json!({ "path": "short.txt", "oldPath": null, "status": "modified" }),
                Some("not-an-oid"),
                Preference::default(),
                |_, _| Ok(String::new()),
                |_, _| Err(REQUEST_FAILED),
                is_hex_oid,
                always_safe,
                no_redact,
            ),
            Err("invalid_request")
        );
        assert_eq!(
            run_wt_mock(
                &repo.dir,
                &json!({ "path": "short.txt", "oldPath": null, "status": "untracked" }),
                Some("bogus-encoding"),
                |_, _| Ok(String::new()),
                |_, _| Err(REQUEST_FAILED),
            ),
            Err("invalid_request")
        );

        // Active custom external filter is rejected before `cat-file --filters` runs.
        repo.write("custom.bin", b"hello\n");
        assert_eq!(
            run_wt_mock(
                &repo.dir,
                &json!({ "path": "custom.bin", "oldPath": null, "status": "modified" }),
                None,
                |_root, args| {
                    match args {
                    ["ls-tree", "-z", "-l", "HEAD", "--", "custom.bin"] => {
                        Ok(ls_blob("custom.bin", 6))
                    }
                    [
                        "check-attr",
                        "-z",
                        "filter",
                        "working-tree-encoding",
                        "--",
                        "custom.bin",
                    ] => Ok(
                        "custom.bin\0filter\0custom-smudge\0custom.bin\0working-tree-encoding\0unspecified\0"
                            .to_owned(),
                    ),
                    _ => panic!("unexpected git text call: {args:?}"),
                }
                },
                |_root, args| panic!("cat-file must not run when filter is set: {args:?}"),
            ),
            Err(OPERATION_RESTRICTED)
        );

        // `filter=lfs` stays native under `GIT_LFS_SKIP_SMUDGE=1` and neutralized repo filters.
        repo.write(
            "lfs.bin",
            b"version https://git-lfs.github.com/spec/v1\nnew\n",
        );
        let lfs_res = run_wt_mock(
            &repo.dir,
            &json!({ "path": "lfs.bin", "oldPath": null, "status": "modified" }),
            None,
            |_root, args| match args {
                ["ls-tree", "-z", "-l", "HEAD", "--", "lfs.bin"] => Ok(ls_blob("lfs.bin", 48)),
                [
                    "check-attr",
                    "-z",
                    "filter",
                    "working-tree-encoding",
                    "--",
                    "lfs.bin",
                ] => Ok(
                    "lfs.bin\0filter\0lfs\0lfs.bin\0working-tree-encoding\0unspecified\0"
                        .to_owned(),
                ),
                _ => panic!("unexpected git text call: {args:?}"),
            },
            |_root, args| match args {
                ["cat-file", "--filters", "HEAD:lfs.bin"] => {
                    Ok(b"version https://git-lfs.github.com/spec/v1\nold\n".to_vec())
                }
                _ => panic!("unexpected git bytes call: {args:?}"),
            },
        )
        .expect("lfs diff stays native");
        assert_eq!(lfs_res["kind"], "text");
    }

    #[test]
    fn large_two_sided_diff_uses_bounded_patch_fallback() {
        let repo = TempRepo::new();
        let big = vec![b'a'; (DIFF_SIDE_LIMIT as usize) + 32];
        repo.write("big.txt", &big);

        let patch_bytes = concat!(
            "diff --git a/big.txt b/big.txt\n",
            "--- a/big.txt\n",
            "+++ b/big.txt\n",
            "@@ -100,3 +100,3 @@\n",
            " keep\n",
            "-old_line\n",
            "+new_line\n",
        )
        .as_bytes()
        .to_vec();

        let out = run_wt_mock(
            &repo.dir,
            &json!({ "path": "big.txt", "oldPath": null, "status": "modified" }),
            None,
            |_root, args| match args {
                ["ls-tree", "-z", "-l", "HEAD", "--", "big.txt"] => {
                    Ok(ls_blob("big.txt", (DIFF_SIDE_LIMIT as usize) + 32))
                }
                [
                    "check-attr",
                    "-z",
                    "filter",
                    "working-tree-encoding",
                    "--",
                    "big.txt",
                ] => Ok(attr_unspecified("big.txt")),
                _ => Err(REQUEST_FAILED),
            },
            |_root, args| match args {
                [
                    "--literal-pathspecs",
                    "diff",
                    "--no-ext-diff",
                    "--no-color",
                    "--no-textconv",
                    "--src-prefix=a/",
                    "--dst-prefix=b/",
                    "-U3",
                    "HEAD",
                    "--",
                    "big.txt",
                ] => Ok(patch_bytes.clone()),
                _ => Err(REQUEST_FAILED),
            },
        )
        .expect("bounded patch fallback");
        assert_eq!(
            out,
            json!({
                "kind": "text",
                "rows": [
                    [100, 100, "keep"],
                    [101, null, "old_line"],
                    [null, 101, "new_line"],
                ],
                "truncated": false,
                "masked": false,
                "encoding": { "before": "utf-8", "after": "utf-8", "chosen": null },
            })
        );

        // Late-NUL >1 MiB binary detected via `git diff` binary marker.
        let bin_out = run_wt_mock(
            &repo.dir,
            &json!({ "path": "big.txt", "oldPath": null, "status": "modified" }),
            None,
            |_root, args| match args {
                ["ls-tree", "-z", "-l", "HEAD", "--", "big.txt"] => {
                    Ok(ls_blob("big.txt", (DIFF_SIDE_LIMIT as usize) + 32))
                }
                [
                    "check-attr",
                    "-z",
                    "filter",
                    "working-tree-encoding",
                    "--",
                    "big.txt",
                ] => Ok(attr_unspecified("big.txt")),
                _ => Err(REQUEST_FAILED),
            },
            |_root, args| match args {
                ["--literal-pathspecs", "diff", ..] => {
                    Ok(b"diff --git a/big.txt b/big.txt\nBinary files a/big.txt and b/big.txt differ\n".to_vec())
                }
                _ => Err(REQUEST_FAILED),
            },
        )
        .expect("late-nul binary");
        assert_eq!(bin_out["kind"], "binary");
    }

    #[test]
    fn runs_real_temp_repo_root_merge_rename_encoding_binary_and_subrepo() {
        let git_ok = Command::new("git")
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !git_ok {
            return;
        }

        // Git for Windows does not accept a verbatim path in GIT_CONFIG_GLOBAL.
        let root =
            std::env::temp_dir().join(format!("kettu-diff-real-{}", getrandom::u64().unwrap()));
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let repo = root.join("main-repo");
        let subrepo = repo.join("packages").join("sub");
        let worktree = root.join("linked-wt");
        let empty_cfg = root.join("empty.gitconfig");
        fs::create_dir_all(&subrepo).expect("create repo dirs");
        fs::write(&empty_cfg, "").expect("write empty gitconfig");

        let git = |dir: &Path, args: &[&str]| -> String {
            let out = Command::new("git")
                .current_dir(dir)
                .args(args)
                .env("GIT_CONFIG_GLOBAL", &empty_cfg)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .output()
                .expect("run git");
            assert!(
                out.status.success(),
                "git failed ({args:?}): {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };

        // Initialize main repo with a root commit containing UTF-8, GB18030, and binary files.
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["config", "core.autocrlf", "false"]);
        fs::write(repo.join("a.txt"), "root line\n").unwrap();
        let gbk_v1 = "// \u{521d}\u{59cb}\u{5316}\u{6570}\u{636e}\u{5e93}\u{8fde}\u{63a5}\u{ff0c}\u{5931}\u{8d25}\u{65f6}\u{8fd4}\u{56de}\u{9519}\u{8bef}\u{4fe1}\u{606f}\n";
        let (gbk_v1_bytes, _, _) = encoding_rs::GB18030.encode(gbk_v1);
        fs::write(repo.join("legacy.txt"), &gbk_v1_bytes).unwrap();
        fs::write(repo.join("img.bin"), [0x89, 0x50, 0x4e, 0x47, 0x00, 0x01]).unwrap();
        git(&repo, &["add", "a.txt", "legacy.txt", "img.bin"]);
        git(
            &repo,
            &["-c", "commit.gpgsign=false", "commit", "-m", "root"],
        );
        let root_oid = git(&repo, &["rev-parse", "HEAD"]);

        // Root commit diff: old side is absent.
        let root_diff = preview(
            &repo,
            &json!({ "path": "a.txt", "oldPath": null, "status": "added" }),
            Some(&root_oid),
            Preference::default(),
        )
        .expect("root commit diff");
        assert_eq!(root_diff["rows"], json!([[null, 1, "root line"]]));

        // Root commit binary diff.
        let bin_diff = preview(
            &repo,
            &json!({ "path": "img.bin", "oldPath": null, "status": "added" }),
            Some(&root_oid),
            Preference::default(),
        )
        .expect("root binary diff");
        assert_eq!(bin_diff["kind"], "binary");

        // Branch + merge commit + rename.
        git(&repo, &["checkout", "-b", "feat"]);
        fs::write(repo.join("feat.txt"), "from feat\n").unwrap();
        git(&repo, &["add", "feat.txt"]);
        git(
            &repo,
            &["-c", "commit.gpgsign=false", "commit", "-m", "feat"],
        );

        git(&repo, &["checkout", "main"]);
        git(&repo, &["mv", "a.txt", "b.txt"]);
        fs::write(repo.join("b.txt"), "renamed line\n").unwrap();
        git(&repo, &["add", "b.txt"]);
        git(
            &repo,
            &["-c", "commit.gpgsign=false", "commit", "-m", "rename"],
        );
        let rename_oid = git(&repo, &["rev-parse", "HEAD"]);

        let rename_diff = preview(
            &repo,
            &json!({ "path": "b.txt", "oldPath": "a.txt", "status": "renamed" }),
            Some(&rename_oid),
            Preference::default(),
        )
        .expect("rename commit diff");
        assert_eq!(
            rename_diff["rows"],
            json!([[1, null, "root line"], [null, 1, "renamed line"]])
        );

        git(
            &repo,
            &[
                "-c",
                "commit.gpgsign=false",
                "merge",
                "--no-ff",
                "feat",
                "-m",
                "merge feat",
            ],
        );
        let merge_oid = git(&repo, &["rev-parse", "HEAD"]);
        let merge_diff = preview(
            &repo,
            &json!({ "path": "feat.txt", "oldPath": null, "status": "added" }),
            Some(&merge_oid),
            Preference::default(),
        )
        .expect("merge commit first-parent diff");
        assert_eq!(merge_diff["rows"], json!([[null, 1, "from feat"]]));

        // Working-tree non-UTF-8 modification and encoding override.
        let gbk_v2 = "// \u{66f4}\u{65b0}\u{6570}\u{636e}\u{5e93}\u{8fde}\u{63a5}\u{ff0c}\u{5931}\u{8d25}\u{65f6}\u{8fd4}\u{56de}\u{9519}\u{8bef}\u{4fe1}\u{606f}\n";
        let (gbk_v2_bytes, _, _) = encoding_rs::GB18030.encode(gbk_v2);
        fs::write(repo.join("legacy.txt"), &gbk_v2_bytes).unwrap();
        let gbk_wt = preview(
            &repo,
            &json!({ "path": "legacy.txt", "oldPath": null, "status": "modified" }),
            None,
            Preference::default(),
        )
        .expect("gbk working tree diff");
        assert_eq!(
            gbk_wt["encoding"],
            json!({ "before": "gb18030", "after": "gb18030", "chosen": null })
        );
        assert_eq!(gbk_wt["rows"][0][2], gbk_v1.trim_end_matches('\n'));
        assert_eq!(gbk_wt["rows"][1][2], gbk_v2.trim_end_matches('\n'));

        let override_wt = preview(
            &repo,
            &json!({ "path": "legacy.txt", "oldPath": null, "status": "modified" }),
            None,
            Preference {
                file: Some("gb18030"),
                project: None,
                insisted: true,
            },
        )
        .expect("gbk override diff");
        assert_eq!(override_wt["encoding"]["chosen"], "gb18030");

        // Independent nested subrepository reuses `preview` directly via its own root.
        git(&subrepo, &["init", "-b", "main"]);
        git(&subrepo, &["config", "core.autocrlf", "false"]);
        fs::write(subrepo.join("lib.rs"), "pub fn v() -> u32 { 1 }\n").unwrap();
        git(&subrepo, &["add", "lib.rs"]);
        git(
            &subrepo,
            &["-c", "commit.gpgsign=false", "commit", "-m", "sub init"],
        );
        fs::write(subrepo.join("lib.rs"), "pub fn v() -> u32 { 2 }\n").unwrap();
        let sub_diff = preview(
            &subrepo,
            &json!({ "path": "lib.rs", "oldPath": null, "status": "modified" }),
            None,
            Preference::default(),
        )
        .expect("subrepo working tree diff");
        assert_eq!(
            sub_diff["rows"],
            json!([
                [1, null, "pub fn v() -> u32 { 1 }"],
                [null, 1, "pub fn v() -> u32 { 2 }"],
            ])
        );

        // Linked worktree (`.git` file) works through both `diff` and `preview`.
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "wt-branch",
                worktree.to_str().expect("utf8 worktree path"),
            ],
        );
        fs::write(worktree.join("b.txt"), "worktree edit\n").unwrap();
        let wt_diff = diff(
            &worktree,
            &json!({ "path": "b.txt", "oldPath": null, "status": "modified" }),
        )
        .expect("worktree diff");
        assert_eq!(
            wt_diff["rows"],
            json!([[1, null, "renamed line"], [null, 1, "worktree edit"]])
        );

        // Large (>1 MiB) tracked file falls back to bounded unified patch.
        let mut lines: Vec<String> = (1..=18_000)
            .map(|i| format!("line_{i:05}_{}", "x".repeat(56)))
            .collect();
        let large_v1 = format!("{}\n", lines.join("\n"));
        assert!(large_v1.len() as u64 > DIFF_SIDE_LIMIT);
        fs::write(repo.join("big.txt"), &large_v1).unwrap();
        git(&repo, &["add", "big.txt"]);
        git(
            &repo,
            &["-c", "commit.gpgsign=false", "commit", "-m", "large"],
        );
        lines[14_999] = "line_15000_UPDATED".to_owned();
        fs::write(repo.join("big.txt"), format!("{}\n", lines.join("\n"))).unwrap();
        let large_wt = preview(
            &repo,
            &json!({ "path": "big.txt", "oldPath": null, "status": "modified" }),
            None,
            Preference::default(),
        )
        .expect("large bounded patch");
        assert_eq!(large_wt["kind"], "text");
        assert!(
            large_wt["rows"]
                .as_array()
                .expect("rows")
                .iter()
                .any(|row| row[2] == "line_15000_UPDATED")
        );
    }
}
