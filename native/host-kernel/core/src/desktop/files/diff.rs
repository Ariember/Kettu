//! Native read-only `files.diff` implementation for `desktop::files`.
//!
//! Mirrors `case 'diff'` / `buildFileDiffView` / `parseUnifiedPatch` in
//! `native/desktop/preview/live-files.ts`, `readFileDiff` in
//! `src/agent-host/git/details.ts`, and `FileDiffTask::preview` in
//! `native/host-kernel/src/file_diff.rs`.
//!
//! Reuses `git_read` hardened read-only Git execution (`--no-optional-locks`,
//! `GIT_OPTIONAL_LOCKS=0`, neutralized repo-local filters).
//! Decodes UTF-8, UTF-16, and persisted/detected legacy encodings natively via
//! `encoding.rs`, including subdirectory workspaces inside an outer Git repository.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::ops::Range;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::encoding::{
    EncodingChoice, PatchSide, decode_patch, decode_sides, decode_text, load_encoding_choice,
    resolve_encoding_place,
};
use super::git_read;
use super::roots;
use super::{
    CanonicalRoot, check_optional_fields, is_bidi_control, is_gone_error, is_sensitive_file,
    is_symlink_or_reparse, open_verified_regular_file, path_key, redact_log_text,
    require_safe_path, resolve_confined, utf16_len, validate_root, within_key,
};

const DIFF_SIDE_LIMIT: u64 = 1024 * 1024;
const LARGE_DISK_BINARY_SNIFF_BYTES: usize = 8 * 1024;
const BLOB_FILTER_MAX_BYTES: usize = 2 * 1024 * 1024 + 64 * 1024;

const DIFF_PATCH_MAX_BYTES: usize = 256 * 1024;
const DIFF_PATCH_MAX_BUFFER: usize = DIFF_PATCH_MAX_BYTES + 4_096;
const DIFF_PATCH_MAX_LINE_CHARS: usize = 4_000;

const DIFF_CONTEXT_LINES: usize = 3;
const MAX_DIFF_HUNKS: usize = 200;
const MAX_DIFF_LINES: usize = 2_000;
const MAX_DIFF_BYTES: usize = 512 * 1024;

const MYERS_MAX_LINES: usize = 20_000;
const MYERS_MAX_D: usize = 1_500;

const DIFF_EXTRA_CONFIG: &[&str] = &[
    "diff.external=",
    "diff.mnemonicPrefix=false",
    "diff.noprefix=false",
];
const DIFF_EXTRA_ENV: &[(&str, &str)] = &[("GIT_LFS_SKIP_SMUDGE", "1")];

#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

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

fn is_valid_git_ref(value: &str) -> bool {
    (4..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_full_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Native read-only handler for `action: "diff"`, mirroring `live-files.ts`.
pub(super) fn handle_diff(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path"], &["oldPath", "ref", "root"])?;
    let target_root =
        roots::resolve_target_root(profile, base, workspace_root, project, body.get("root"))?;
    let rel_path = require_safe_path(body, "path")?;
    if is_sensitive_file(rel_path) {
        return Err("operation_restricted");
    }

    let old_path = match body.get("oldPath") {
        None | Some(Value::Null) => None,
        Some(_) => {
            let old = require_safe_path(body, "oldPath")?;
            if is_sensitive_file(old) {
                return Err("operation_restricted");
            }
            Some(old)
        }
    };

    let git_ref = match body.get("ref") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if is_valid_git_ref(s) => Some(s.as_str()),
        Some(_) => return Err("invalid_request"),
    };

    let canonical_root = validate_root(&target_root)?;
    let Some(repo) = git_read::resolve_git_toplevel(&canonical_root)? else {
        // Matches `git.fileDiff` throwing `notRepository` -> safe `request_failed`.
        return Err("request_failed");
    };
    let git_cwd = &repo.canon_repo;
    let to_repo_path = |p: &str| match repo.workspace_prefix.as_deref() {
        Some(prefix) => format!("{prefix}/{p}"),
        None => p.to_owned(),
    };

    let place = resolve_encoding_place(
        profile,
        base,
        workspace_root,
        &target_root,
        git_cwd,
        rel_path,
    )?;
    let choice = load_encoding_choice(profile, &place)?;

    let old_name = old_path.unwrap_or(rel_path);
    let git_rel_path = to_repo_path(rel_path);
    let git_old_name = to_repo_path(old_name);
    let git_old_path = old_path.map(to_repo_path);
    let (old_side, new_side, commit_revs): (RawSide, RawSide, Option<(String, String)>) =
        match git_ref {
            None => {
                let disk_side = read_disk_side(&canonical_root, rel_path)?;
                let head_side = if is_unborn_head(git_cwd)? {
                    RawSide::Missing
                } else {
                    match probe_tree_entry(git_cwd, "HEAD", &git_old_name)? {
                        TreeEntry::Missing => RawSide::Missing,
                        TreeEntry::Blob { size, .. } if size > DIFF_SIDE_LIMIT => RawSide::TooLarge,
                        TreeEntry::Blob {
                            size,
                            is_symlink: true,
                        } => read_raw_blob(git_cwd, "HEAD", &git_old_name, size)?,
                        TreeEntry::Blob {
                            size,
                            is_symlink: false,
                        } => read_checkout_blob(git_cwd, &git_old_name, size)?,
                    }
                };
                (head_side, disk_side, None)
            }
            Some(raw_ref) => {
                let (resolved_oid, parent_oid) = resolve_commit_parents(git_cwd, raw_ref)?;
                let old_side = match parent_oid.as_deref() {
                    None => RawSide::Missing,
                    Some(parent) => read_commit_side(git_cwd, parent, &git_old_name)?,
                };
                let new_side = read_commit_side(git_cwd, &resolved_oid, &git_rel_path)?;
                let revs = parent_oid.map(|parent| (parent, resolved_oid));
                (old_side, new_side, revs)
            }
        };

    let binary_response = |chosen: Option<&str>| {
        json!({
            "kind": "binary",
            "path": rel_path,
            "encoding": {
                "before": Value::Null,
                "after": Value::Null,
                "chosen": chosen,
            },
        })
    };

    if old_side.is_binary() || new_side.is_binary() {
        return Ok(binary_response(choice.file.map(|e| e.as_str())));
    }

    let too_large = old_side.is_too_large() || new_side.is_too_large();
    if too_large {
        if old_side
            .bytes()
            .is_some_and(|b| decode_text(b, choice, None).is_none())
            || new_side
                .bytes()
                .is_some_and(|b| decode_text(b, choice, None).is_none())
        {
            return Ok(binary_response(choice.file.map(|e| e.as_str())));
        }
        if old_side.is_present() && new_side.is_present() {
            return build_large_patch_view(
                &canonical_root,
                git_cwd,
                rel_path,
                old_path,
                &git_rel_path,
                git_old_path.as_deref(),
                git_ref,
                commit_revs.as_ref().map(|(p, c)| (p.as_str(), c.as_str())),
                choice,
            );
        }
        return Ok(json!({
            "kind": "too-large",
            "path": rel_path,
            "reason": "file-too-large",
        }));
    }

    let (old_text, new_text, before_enc, after_enc, chosen_enc) =
        match (old_side.bytes(), new_side.bytes()) {
            (Some(a), Some(b)) => {
                let sides = decode_sides(a, b, choice);
                let (Some(old_dec), Some(new_dec)) = (sides.before, sides.after) else {
                    return Ok(binary_response(choice.file.map(|e| e.as_str())));
                };
                let chosen = old_dec.chosen.or(new_dec.chosen).map(|e| e.as_str());
                (
                    Some(old_dec.text),
                    Some(new_dec.text),
                    Some(old_dec.encoding.as_str()),
                    Some(new_dec.encoding.as_str()),
                    chosen,
                )
            }
            (Some(a), None) => {
                let Some(old_dec) = decode_text(a, choice, None) else {
                    return Ok(binary_response(choice.file.map(|e| e.as_str())));
                };
                (
                    Some(old_dec.text),
                    None,
                    Some(old_dec.encoding.as_str()),
                    None,
                    old_dec.chosen.map(|e| e.as_str()),
                )
            }
            (None, Some(b)) => {
                let Some(new_dec) = decode_text(b, choice, None) else {
                    return Ok(binary_response(choice.file.map(|e| e.as_str())));
                };
                (
                    None,
                    Some(new_dec.text),
                    None,
                    Some(new_dec.encoding.as_str()),
                    new_dec.chosen.map(|e| e.as_str()),
                )
            }
            (None, None) => (None, None, None, None, choice.file.map(|e| e.as_str())),
        };

    build_text_diff_view(
        rel_path,
        old_path,
        git_ref,
        old_text.as_deref(),
        new_text.as_deref(),
        before_enc,
        after_enc,
        chosen_enc,
    )
}

// ---------------------------------------------------------------------------
// Working-tree and Git object readers (read-only, symlink-safe)
// ---------------------------------------------------------------------------

fn read_symlink_target_bytes(path: &Path) -> Result<RawSide, &'static str> {
    let target = fs::read_link(path).map_err(|_| "request_failed")?;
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

fn classify_large_probe(probe: &[u8]) -> RawSide {
    if memchr::memchr(0, probe).is_some() {
        RawSide::Binary
    } else {
        RawSide::TooLarge
    }
}

fn read_disk_side(root: &CanonicalRoot, rel: &str) -> Result<RawSide, &'static str> {
    let segments: Vec<&str> = rel.split('/').collect();
    let mut current = root.path.clone();

    for (idx, seg) in segments.iter().enumerate() {
        current.push(seg);
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(err) if is_gone_error(&err) => return Ok(RawSide::Missing),
            Err(_) => return Err("request_failed"),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != root.dev {
                return Err("operation_restricted");
            }
        }
        if idx + 1 < segments.len() {
            if is_symlink_or_reparse(&meta) {
                let canon = match fs::canonicalize(&current) {
                    Ok(canon) => canon,
                    Err(err) if is_gone_error(&err) => return Ok(RawSide::Missing),
                    Err(_) => return Err("operation_restricted"),
                };
                if !within_key(&root.key, &path_key(&canon)) {
                    return Err("operation_restricted");
                }
                current = canon;
                continue;
            }
            if meta.is_dir() {
                continue;
            }
            return if meta.is_file() {
                Ok(RawSide::Missing)
            } else {
                Err("operation_restricted")
            };
        }

        if meta.file_type().is_symlink() {
            // Git records a symlink's target string directly without following the link.
            return read_symlink_target_bytes(&current);
        }
        if is_symlink_or_reparse(&meta) {
            return Err("operation_restricted");
        }
        if meta.is_dir() {
            return Ok(RawSide::Missing);
        }
        if !meta.is_file() {
            return Err("operation_restricted");
        }
        return read_regular_disk_file(root, &current, &meta);
    }
    Err("invalid_path")
}

fn read_regular_disk_file(
    root: &CanonicalRoot,
    current: &Path,
    pre: &fs::Metadata,
) -> Result<RawSide, &'static str> {
    let canonical = match fs::canonicalize(current) {
        Ok(c) => c,
        Err(err) if is_gone_error(&err) => return Ok(RawSide::Missing),
        Err(_) => return Err("request_failed"),
    };
    if !within_key(&root.key, &path_key(&canonical)) {
        return Err("operation_restricted");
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
        Err(_) => return Err("request_failed"),
    };
    let post = file.metadata().map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&post) || !post.is_file() {
        return Err("operation_restricted");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if post.dev() != pre.dev() || post.ino() != pre.ino() {
            return Err("request_failed");
        }
    }
    #[cfg(not(unix))]
    let _ = pre;

    if post.len() > DIFF_SIDE_LIMIT {
        let mut probe = Vec::with_capacity(LARGE_DISK_BINARY_SNIFF_BYTES);
        file.take(LARGE_DISK_BINARY_SNIFF_BYTES as u64)
            .read_to_end(&mut probe)
            .map_err(|_| "request_failed")?;
        return Ok(classify_large_probe(&probe));
    }

    let mut bytes = Vec::with_capacity((post.len() as usize).min(64 * 1024));
    file.take(DIFF_SIDE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "request_failed")?;
    if (bytes.len() as u64) > DIFF_SIDE_LIMIT {
        return Ok(classify_large_probe(
            &bytes[..bytes.len().min(LARGE_DISK_BINARY_SNIFF_BYTES)],
        ));
    }
    Ok(RawSide::Bytes(bytes))
}

fn is_unborn_head(repo_root: &Path) -> Result<bool, &'static str> {
    let out = git_read::run_git_ro_status(
        repo_root,
        &["rev-parse", "--verify", "--quiet", "HEAD"],
        false,
    )?;
    if out.code == Some(0) && !out.truncated {
        let trimmed = out.stdout.trim();
        if is_full_oid(trimmed) {
            return Ok(false);
        }
        return Err("request_failed");
    }
    if out.code == Some(1) && out.stdout.trim().is_empty() {
        let status = git_read::run_git_ro(
            repo_root,
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "-z",
                "--untracked-files=no",
            ],
        )?;
        if status
            .split('\0')
            .any(|rec| rec == "# branch.oid (initial)")
        {
            return Ok(true);
        }
    }
    Err("request_failed")
}

fn resolve_commit_parents(
    repo_root: &Path,
    raw_ref: &str,
) -> Result<(String, Option<String>), &'static str> {
    let out = git_read::run_git_ro(
        repo_root,
        &["rev-list", "--parents", "-n", "1", raw_ref, "--"],
    )?;
    let trimmed = out.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() || trimmed.contains(['\r', '\n']) {
        return Err("request_failed");
    }
    let mut parts = trimmed.split_ascii_whitespace();
    let commit = parts.next().ok_or("request_failed")?;
    if !is_full_oid(commit)
        || commit.len() < raw_ref.len()
        || !commit[..raw_ref.len()].eq_ignore_ascii_case(raw_ref)
    {
        return Err("request_failed");
    }
    let mut first_parent = None;
    for parent in parts {
        if !is_full_oid(parent) {
            return Err("request_failed");
        }
        if first_parent.is_none() {
            first_parent = Some(parent.to_owned());
        }
    }
    Ok((commit.to_owned(), first_parent))
}

fn probe_tree_entry(repo_root: &Path, rev: &str, path: &str) -> Result<TreeEntry, &'static str> {
    let output = git_read::run_git_ro(
        repo_root,
        &[
            "--literal-pathspecs",
            "ls-tree",
            "-z",
            "-l",
            rev,
            "--",
            path,
        ],
    )?;
    parse_ls_tree_entry(&output, path)
}

fn parse_ls_tree_entry(output: &str, expected_path: &str) -> Result<TreeEntry, &'static str> {
    if output.is_empty() {
        return Ok(TreeEntry::Missing);
    }
    let record = output.strip_suffix('\0').ok_or("request_failed")?;
    if record.contains('\0') {
        return Err("request_failed");
    }
    let (meta, entry_path) = record.split_once('\t').ok_or("request_failed")?;
    if entry_path != expected_path {
        return Err("request_failed");
    }
    let mut parts = meta.split_ascii_whitespace();
    let (Some(mode), Some(obj_type), Some(oid), Some(size_str), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err("request_failed");
    };
    if !is_full_oid(oid) {
        return Err("request_failed");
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
        return Err("request_failed");
    }
    let size = size_str.parse::<u64>().map_err(|_| "request_failed")?;
    Ok(TreeEntry::Blob { size, is_symlink })
}

/// Returns `-c` overrides neutralizing any `filter=<name>` attribute declared for `path`
/// so read-only `cat-file --filters` and `git diff` never execute external filter commands.
fn collect_path_filter_overrides(
    repo_root: &Path,
    path: &str,
) -> Result<Vec<String>, &'static str> {
    let attr_out = git_read::run_git_ro(
        repo_root,
        &[
            "--literal-pathspecs",
            "check-attr",
            "-z",
            "filter",
            "--",
            path,
        ],
    )?;
    let fields: Vec<&str> = attr_out
        .strip_suffix('\0')
        .ok_or("request_failed")?
        .split('\0')
        .collect();
    if fields.len() != 3 || fields[0] != path || fields[1] != "filter" {
        return Err("request_failed");
    }
    let val = fields[2];
    if matches!(val, "unspecified" | "unset")
        || val.is_empty()
        || val.contains(['\0', '\r', '\n', '='])
    {
        return Ok(Vec::new());
    }
    Ok(vec![
        format!("filter.{val}.clean="),
        format!("filter.{val}.smudge="),
        format!("filter.{val}.process="),
        format!("filter.{val}.required=false"),
    ])
}

fn read_checkout_blob(
    repo_root: &Path,
    old_name: &str,
    size: u64,
) -> Result<RawSide, &'static str> {
    let filter_overrides = collect_path_filter_overrides(repo_root, old_name)?;
    let extra_refs: Vec<&str> = filter_overrides.iter().map(String::as_str).collect();
    if size == 0 {
        return Ok(RawSide::Bytes(Vec::new()));
    }
    let spec = format!("HEAD:{old_name}");
    let out = git_read::run_git_ro_bytes_bounded(
        repo_root,
        &["cat-file", "--filters", &spec],
        &extra_refs,
        DIFF_EXTRA_ENV,
        BLOB_FILTER_MAX_BYTES,
        false,
    )?;
    if out.code != Some(0) || out.truncated {
        return Err("request_failed");
    }
    Ok(RawSide::Bytes(out.stdout))
}

fn read_raw_blob(
    repo_root: &Path,
    rev: &str,
    path: &str,
    size: u64,
) -> Result<RawSide, &'static str> {
    if size == 0 {
        return Ok(RawSide::Bytes(Vec::new()));
    }
    let spec = format!("{rev}:{path}");
    let out = git_read::run_git_ro_bytes_bounded(
        repo_root,
        &["cat-file", "blob", &spec],
        &[],
        &[],
        (DIFF_SIDE_LIMIT as usize) + 1,
        false,
    )?;
    if out.code != Some(0) || out.truncated {
        return Err("request_failed");
    }
    Ok(RawSide::Bytes(out.stdout))
}

fn read_commit_side(repo_root: &Path, rev: &str, path: &str) -> Result<RawSide, &'static str> {
    match probe_tree_entry(repo_root, rev, path)? {
        TreeEntry::Missing => Ok(RawSide::Missing),
        TreeEntry::Blob { size, .. } if size > DIFF_SIDE_LIMIT => Ok(RawSide::TooLarge),
        TreeEntry::Blob { size, .. } => read_raw_blob(repo_root, rev, path, size),
    }
}

// ---------------------------------------------------------------------------
// Bounded >1 MiB unified patch fallback (parity with details.ts + live-files.ts)
// ---------------------------------------------------------------------------

fn is_binary_git_diff_bytes(bytes: &[u8]) -> bool {
    if memchr::memchr(0, bytes).is_some() {
        return true;
    }
    for raw in bytes.split(|&b| b == b'\n') {
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        if line.starts_with(b"@@ ") {
            return false;
        }
        if line == b"GIT binary patch"
            || (line.starts_with(b"Binary files ") && line.ends_with(b" differ"))
        {
            return true;
        }
    }
    false
}

fn has_long_patch_line(output: &str, max_line_chars: usize) -> bool {
    let mut in_hunk = false;
    for raw in output.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.starts_with("diff --git ") {
            in_hunk = false;
        } else if let Some(rest) = line.strip_prefix("@@ ") {
            if rest.contains(" @@") {
                in_hunk = true;
            }
        } else if in_hunk
            && matches!(line.as_bytes().first(), Some(b'+' | b'-' | b' '))
            && utf16_len(&line[1..]) > max_line_chars
        {
            return true;
        }
    }
    false
}

fn parse_digits(s: &str) -> Option<(usize, &str)> {
    let len = s.bytes().take_while(u8::is_ascii_digit).count();
    if len == 0 {
        return None;
    }
    let val = s[..len].parse::<usize>().ok()?;
    Some((val, &s[len..]))
}

fn parse_optional_count(s: &str) -> Option<(usize, &str)> {
    if let Some(after_comma) = s.strip_prefix(',') {
        parse_digits(after_comma)
    } else {
        Some((1, s))
    }
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize, usize, usize)> {
    let rest = line.strip_prefix("@@ -")?;
    let (old_start, rest) = parse_digits(rest)?;
    let (old_lines, rest) = parse_optional_count(rest)?;
    let rest = rest.strip_prefix(" +")?;
    let (new_start, rest) = parse_digits(rest)?;
    let (new_lines, rest) = parse_optional_count(rest)?;
    if !rest.starts_with(" @@") {
        return None;
    }
    Some((old_start, old_lines, new_start, new_lines))
}

fn has_single_section_and_hunk(patch: &str) -> bool {
    let mut sections = 0usize;
    let mut has_hunk = false;
    for raw in patch.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.starts_with("diff --git ") {
            sections += 1;
        } else if !has_hunk && parse_hunk_header(line).is_some() {
            has_hunk = true;
        }
    }
    sections == 1 && has_hunk
}

fn read_patch_sample(
    canonical_root: &CanonicalRoot,
    repo_root: &Path,
    rel_path: &str,
    git_rel_path: &str,
    git_old_name: &str,
    commit_revs: Option<(&str, &str)>,
    side: PatchSide,
) -> Option<Vec<u8>> {
    const SAMPLE_LIMIT: usize = 32 * 1024;
    match (commit_revs, side) {
        (None, PatchSide::After) => {
            let target = resolve_confined(canonical_root, rel_path, true).ok()?;
            let (mut file, _) = open_verified_regular_file(&target).ok()?;
            let mut buf = Vec::with_capacity(SAMPLE_LIMIT);
            (&mut file)
                .take(SAMPLE_LIMIT as u64)
                .read_to_end(&mut buf)
                .ok()?;
            Some(buf)
        }
        (None, PatchSide::Before) => {
            let spec = format!("HEAD:{git_old_name}");
            git_read::run_git_ro_bytes_bounded(
                repo_root,
                &["cat-file", "blob", &spec],
                DIFF_EXTRA_CONFIG,
                DIFF_EXTRA_ENV,
                SAMPLE_LIMIT,
                true,
            )
            .ok()
            .filter(|out| out.code == Some(0) || out.truncated)
            .map(|out| out.stdout)
        }
        (Some((parent, commit)), side) => {
            let spec = match side {
                PatchSide::Before => format!("{parent}:{git_old_name}"),
                PatchSide::After => format!("{commit}:{git_rel_path}"),
            };
            git_read::run_git_ro_bytes_bounded(
                repo_root,
                &["cat-file", "blob", &spec],
                DIFF_EXTRA_CONFIG,
                DIFF_EXTRA_ENV,
                SAMPLE_LIMIT,
                true,
            )
            .ok()
            .filter(|out| out.code == Some(0) || out.truncated)
            .map(|out| out.stdout)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_large_patch_view(
    canonical_root: &CanonicalRoot,
    repo_root: &Path,
    rel_path: &str,
    old_path: Option<&str>,
    git_rel_path: &str,
    git_old_path: Option<&str>,
    git_ref: Option<&str>,
    commit_revs: Option<(&str, &str)>,
    choice: EncodingChoice,
) -> Result<Value, &'static str> {
    let git_old_name = git_old_path.unwrap_or(git_rel_path);
    let renamed = git_old_path.is_some_and(|old| old != git_rel_path);

    let mut extra_owned: Vec<String> = Vec::new();
    if git_ref.is_none() {
        extra_owned.extend(collect_path_filter_overrides(repo_root, git_old_name)?);
        if renamed {
            extra_owned.extend(collect_path_filter_overrides(repo_root, git_rel_path)?);
        }
    } else if commit_revs.is_none() {
        return Ok(json!({
            "kind": "too-large",
            "path": rel_path,
            "reason": "file-too-large",
        }));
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
    if let Some(old) = git_old_path
        && renamed
    {
        args.push(old);
    }
    args.push(git_rel_path);

    let mut extra_cfg: Vec<&str> = DIFF_EXTRA_CONFIG.to_vec();
    extra_cfg.extend(extra_owned.iter().map(String::as_str));

    let out = git_read::run_git_ro_bytes_bounded(
        repo_root,
        &args,
        &extra_cfg,
        DIFF_EXTRA_ENV,
        DIFF_PATCH_MAX_BUFFER,
        true,
    )?;

    if out.truncated {
        if is_binary_git_diff_bytes(&out.stdout) {
            return Ok(json!({
                "kind": "binary",
                "path": rel_path,
                "encoding": { "before": Value::Null, "after": Value::Null, "chosen": choice.file.map(|e| e.as_str()) },
            }));
        }
        let lossy = String::from_utf8_lossy(&out.stdout);
        let reason = if has_long_patch_line(&lossy, DIFF_PATCH_MAX_LINE_CHARS) {
            "long-lines"
        } else {
            "diff-too-large"
        };
        return Ok(json!({
            "kind": "too-large",
            "path": rel_path,
            "reason": reason,
        }));
    }

    if out.code != Some(0) || out.stdout.is_empty() {
        return Ok(json!({
            "kind": "too-large",
            "path": rel_path,
            "reason": "file-too-large",
        }));
    }
    if is_binary_git_diff_bytes(&out.stdout) {
        return Ok(json!({
            "kind": "binary",
            "path": rel_path,
            "encoding": { "before": Value::Null, "after": Value::Null, "chosen": choice.file.map(|e| e.as_str()) },
        }));
    }

    let decoded = decode_patch(&out.stdout, choice, |side| {
        read_patch_sample(
            canonical_root,
            repo_root,
            rel_path,
            git_rel_path,
            git_old_name,
            commit_revs,
            side,
        )
    });
    let patch = decoded.patch.as_str();
    if out.stdout.len() > DIFF_PATCH_MAX_BYTES {
        let reason = if has_long_patch_line(patch, DIFF_PATCH_MAX_LINE_CHARS) {
            "long-lines"
        } else {
            "diff-too-large"
        };
        return Ok(json!({
            "kind": "too-large",
            "path": rel_path,
            "reason": reason,
        }));
    }
    if !has_single_section_and_hunk(patch) {
        return Ok(json!({
            "kind": "too-large",
            "path": rel_path,
            "reason": "file-too-large",
        }));
    }
    if has_long_patch_line(patch, DIFF_PATCH_MAX_LINE_CHARS) {
        return Ok(json!({
            "kind": "too-large",
            "path": rel_path,
            "reason": "long-lines",
        }));
    }

    let parsed = parse_unified_patch(patch);
    Ok(json!({
        "kind": "text",
        "path": rel_path,
        "oldPath": old_path,
        "ref": git_ref,
        "partial": true,
        "additions": parsed.additions,
        "deletions": parsed.deletions,
        "hunks": parsed.hunks,
        "truncated": parsed.truncated,
        "encoding": {
            "before": decoded.before.as_str(),
            "after": decoded.after.as_str(),
            "chosen": decoded.chosen.map(|e| e.as_str()),
        },
    }))
}

struct ParsedPatch {
    hunks: Vec<Value>,
    additions: usize,
    deletions: usize,
    truncated: bool,
}

fn sanitize_diff_line_text(raw: &str) -> String {
    let trimmed = raw.strip_suffix('\r').unwrap_or(raw);
    let mut cleaned = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if matches!(ch, '\0' | '\r' | '\n') {
            cleaned.push(' ');
        } else if !is_bidi_control(ch) {
            cleaned.push(ch);
        }
    }
    redact_log_text(&cleaned)
}

fn parse_unified_patch(patch: &str) -> ParsedPatch {
    let mut hunks: Vec<(usize, usize, usize, usize, Vec<Value>)> = Vec::new();
    let mut additions = 0usize;
    let mut deletions = 0usize;
    let mut total_lines = 0usize;
    let mut total_bytes = 0usize;
    let mut truncated = false;
    let mut old_line = 0usize;
    let mut new_line = 0usize;

    for raw_line in patch.split('\n') {
        let header_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some((os, ol, ns, nl)) = parse_hunk_header(header_line) {
            if hunks.len() >= MAX_DIFF_HUNKS {
                truncated = true;
                break;
            }
            old_line = os;
            new_line = ns;
            hunks.push((os, ol, ns, nl, Vec::new()));
            continue;
        }
        let Some(current) = hunks.last_mut() else {
            continue;
        };
        if raw_line.starts_with('\\') {
            continue;
        }
        let Some(&prefix) = raw_line.as_bytes().first() else {
            continue;
        };
        if !matches!(prefix, b' ' | b'+' | b'-') {
            continue;
        }
        let text = sanitize_diff_line_text(&raw_line[1..]);
        let cost = text.len() + 24;
        if total_lines >= MAX_DIFF_LINES || total_bytes + cost > MAX_DIFF_BYTES {
            truncated = true;
            break;
        }
        total_lines += 1;
        total_bytes += cost;
        match prefix {
            b'+' => {
                additions += 1;
                current.4.push(json!({
                    "kind": "add",
                    "oldLine": Value::Null,
                    "newLine": new_line,
                    "text": text,
                }));
                new_line += 1;
            }
            b'-' => {
                deletions += 1;
                current.4.push(json!({
                    "kind": "remove",
                    "oldLine": old_line,
                    "newLine": Value::Null,
                    "text": text,
                }));
                old_line += 1;
            }
            _ => {
                current.4.push(json!({
                    "kind": "context",
                    "oldLine": old_line,
                    "newLine": new_line,
                    "text": text,
                }));
                old_line += 1;
                new_line += 1;
            }
        }
    }

    let wire_hunks = hunks
        .into_iter()
        .map(|(old_start, old_lines, new_start, new_lines, lines)| {
            json!({
                "oldStart": old_start,
                "oldLines": old_lines,
                "newStart": new_start,
                "newLines": new_lines,
                "lines": lines,
            })
        })
        .collect();

    ParsedPatch {
        hunks: wire_hunks,
        additions,
        deletions,
        truncated,
    }
}

// ---------------------------------------------------------------------------
// Bounded Myers line diff matching `native/host-kernel/src/file_diff.rs`
// and `buildFileDiffView` in `native/desktop/preview/live-files.ts`
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Equal,
    Delete,
    Insert,
}

fn common_edges<T: PartialEq>(old_lines: &[T], new_lines: &[T]) -> (usize, usize) {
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
    (prefix, suffix)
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

fn diff_lines_bounded<'a>(
    old_lines: &[&'a str],
    new_lines: &[&'a str],
    one_sided: bool,
) -> Option<Vec<Op>> {
    let (prefix, suffix) = common_edges(old_lines, new_lines);
    let mid_old = &old_lines[prefix..old_lines.len() - suffix];
    let mid_new = &new_lines[prefix..new_lines.len() - suffix];
    let (n, m) = (mid_old.len(), mid_new.len());

    if n + m > MYERS_MAX_LINES {
        return None;
    }
    if n == 0 && m == 0 {
        return Some(vec![Op::Equal; prefix]);
    }
    let max_d_budget = if one_sided {
        MYERS_MAX_LINES
    } else {
        MYERS_MAX_D
    };
    let max_d = (n + m).min(max_d_budget);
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

#[allow(clippy::too_many_arguments)]
fn build_text_diff_view(
    rel_path: &str,
    old_path: Option<&str>,
    git_ref: Option<&str>,
    old_text: Option<&str>,
    new_text: Option<&str>,
    before_enc: Option<&str>,
    after_enc: Option<&str>,
    chosen_enc: Option<&str>,
) -> Result<Value, &'static str> {
    let encoding = json!({
        "before": before_enc,
        "after": after_enc,
        "chosen": chosen_enc,
    });
    let before = old_text.unwrap_or("");
    let after = new_text.unwrap_or("");
    if old_text.is_some() && new_text.is_some() && before == after {
        return Ok(json!({
            "kind": "same",
            "path": rel_path,
            "encoding": encoding,
        }));
    }

    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();
    let (prefix, suffix) = common_edges(&old_lines, &new_lines);
    let skip = prefix.saturating_sub(DIFF_CONTEXT_LINES);
    let tail = suffix.saturating_sub(DIFF_CONTEXT_LINES);
    let one_sided = prefix + suffix == old_lines.len().min(new_lines.len());

    let Some(ops) = diff_lines_bounded(
        &old_lines[skip..old_lines.len() - tail],
        &new_lines[skip..new_lines.len() - tail],
        one_sided,
    ) else {
        return Ok(json!({
            "kind": "too-large",
            "path": rel_path,
            "reason": "diff-too-large",
        }));
    };

    let mut additions = 0usize;
    let mut deletions = 0usize;
    let mut preview_truncated = false;
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        match op {
            Op::Equal => continue,
            Op::Insert => additions += 1,
            Op::Delete => deletions += 1,
        }
        let start = index.saturating_sub(DIFF_CONTEXT_LINES);
        let end = (index + 1)
            .saturating_add(DIFF_CONTEXT_LINES)
            .min(ops.len());
        if let Some(last) = ranges.last_mut()
            && start <= last.end
        {
            last.end = end;
        } else if ranges.len() < MAX_DIFF_HUNKS {
            ranges.push(start..end);
        } else {
            preview_truncated = true;
        }
    }

    if additions == 0 && deletions == 0 {
        return Ok(json!({
            "kind": "same",
            "path": rel_path,
            "encoding": encoding,
        }));
    }

    let mut a = skip;
    let mut b = skip;
    let mut cursor = 0usize;
    let mut remaining_lines = MAX_DIFF_LINES;
    let mut total_bytes = 0usize;
    let mut byte_truncated = false;
    let mut hunks: Vec<Value> = Vec::new();

    for range in ranges {
        a += range.start - cursor;
        b += range.start - cursor;
        cursor = range.end;
        let mut kept: Vec<Value> = Vec::new();
        let mut hunk_old_start = 0usize;
        let mut hunk_old_lines = 0usize;
        let mut hunk_new_start = 0usize;
        let mut hunk_new_lines = 0usize;

        for &op in &ops[range] {
            if remaining_lines == 0 {
                preview_truncated = true;
                break;
            }
            let raw_line = if op == Op::Insert {
                new_lines[b]
            } else {
                old_lines[a]
            };
            let old_line = (op != Op::Insert).then(|| {
                a += 1;
                a
            });
            let new_line = (op != Op::Delete).then(|| {
                b += 1;
                b
            });
            remaining_lines -= 1;

            let text = sanitize_diff_line_text(raw_line);
            let cost = text.len() + 24;
            if total_bytes + cost > MAX_DIFF_BYTES {
                byte_truncated = true;
                break;
            }
            total_bytes += cost;

            if let Some(ol) = old_line {
                if hunk_old_start == 0 {
                    hunk_old_start = ol;
                }
                hunk_old_lines += 1;
            }
            if let Some(nl) = new_line {
                if hunk_new_start == 0 {
                    hunk_new_start = nl;
                }
                hunk_new_lines += 1;
            }
            let kind = match op {
                Op::Insert => "add",
                Op::Delete => "remove",
                Op::Equal => "context",
            };
            kept.push(json!({
                "kind": kind,
                "oldLine": old_line,
                "newLine": new_line,
                "text": text,
            }));
        }

        if kept.is_empty() {
            break;
        }
        hunks.push(json!({
            "oldStart": hunk_old_start,
            "oldLines": hunk_old_lines,
            "newStart": hunk_new_start,
            "newLines": hunk_new_lines,
            "lines": kept,
        }));
        if byte_truncated {
            break;
        }
    }

    Ok(json!({
        "kind": "text",
        "path": rel_path,
        "oldPath": old_path,
        "ref": git_ref,
        "partial": false,
        "additions": additions,
        "deletions": deletions,
        "hunks": hunks,
        "truncated": byte_truncated || preview_truncated,
        "encoding": encoding,
    }))
}
