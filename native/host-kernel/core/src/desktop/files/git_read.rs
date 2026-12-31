//! Hardened read-only Git execution and `changes` / `launcher` handlers for `desktop::files`.
//!
//! All Git invocations pass both `GIT_OPTIONAL_LOCKS=0` and `--no-optional-locks` so
//! status, diff, ls-files, check-ignore, and grep never refresh `.git/index`, never create
//! `.git/index.lock`, and never disturb filesystem watchers.
//! Reuses `crate::git::{parse_status_snapshot, parse_changes_snapshot}` for porcelain parsing.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::outside::safe_display_text;
use super::{
    BINARY_PROBE_BYTES, CanonicalRoot, FILE_LIST_LIMIT, FOLDER_LIMIT, MAX_WALK_DEPTH,
    check_optional_fields, is_safe_path, is_symlink_or_reparse, path_key_for, redact_log_text,
    roots, validate_root, within_key_for,
};

const NEEDS_HOST: &str = "needs_host";
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_STDOUT_BYTES: usize = 32 * 1024 * 1024;
const READ_CHUNK_BYTES: usize = 16 * 1024;
const MAX_ANCESTOR_STEPS: usize = super::MAX_GIT_ANCESTOR_STEPS;
const MAX_GITDIR_FILE_BYTES: u64 = 4_096;
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

const GIT_CHANGES_LIMIT: usize = 500;
const MAX_CHANGES_ENTRIES: usize = 5_000;
const UNTRACKED_LINE_COUNT_LIMIT: usize = GIT_CHANGES_LIMIT;
const UNTRACKED_LINE_COUNT_MAX_BYTES: u64 = 1024 * 1024;

#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

const BLOCKED_GIT_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_EXEC_PATH",
];

const REMOVED_CHILD_ENV: &[&str] = &[
    "GIT_EXTERNAL_DIFF",
    "GIT_DIFF_OPTS",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_TEMPLATE_DIR",
    "GIT_FLUSH",
    "GIT_TRACE",
    "GIT_TRACE2",
    "GIT_TRACE2_EVENT",
    "GIT_TRACE2_PERF",
    "GIT_TRACE_PACKET",
    "GIT_TRACE_PERFORMANCE",
    "GIT_TRACE_SETUP",
];

const FIXED_CHILD_ENV: &[(&str, &str)] = &[
    ("GIT_OPTIONAL_LOCKS", "0"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_PAGER", "cat"),
    ("PAGER", "cat"),
    ("GCM_INTERACTIVE", "never"),
    ("NO_PROMPT", "1"),
    ("GIT_NO_LAZY_FETCH", "1"),
    ("GIT_ALLOW_PROTOCOL", "none"),
    ("LC_ALL", "C"),
];

const BASE_CONFIG_OVERRIDES: &[&str] = &[
    "core.fsmonitor=false",
    "core.quotepath=false",
    "core.pager=cat",
    "core.hooksPath=/dev/null",
    "core.alternateRefsCommand=",
    "core.sshCommand=",
    "core.askPass=",
    "gc.auto=0",
    "maintenance.auto=false",
    "log.showSignature=false",
    "protocol.ext.allow=never",
];

pub(super) struct RepoDirs {
    pub work_tree: Option<PathBuf>,
    pub git_dir: PathBuf,
    pub common_dir: PathBuf,
}

pub(super) struct GitExecOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub truncated: bool,
}

pub(super) struct GitBytesOutput {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub truncated: bool,
}

fn is_windows_drive_abs(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn validate_and_normalize_root(root: &Path, is_windows: bool) -> Result<PathBuf, &'static str> {
    let raw = root.to_str().ok_or(NEEDS_HOST)?;
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return Err(NEEDS_HOST);
    }
    let normalized = if is_windows {
        let stripped = match raw.strip_prefix(r"\\?\") {
            Some(rest) if is_windows_drive_abs(rest) && rest.len() < 248 => rest,
            Some(_) => return Err(NEEDS_HOST),
            None => raw,
        };
        if stripped.contains('"')
            || stripped.starts_with(r"\\")
            || stripped.starts_with("//")
            || stripped.starts_with(r"\??\")
            || !is_windows_drive_abs(stripped)
        {
            return Err(NEEDS_HOST);
        }
        stripped
    } else if raw.starts_with('/') {
        raw
    } else {
        return Err(NEEDS_HOST);
    };
    if normalized.split(['/', '\\']).any(|seg| seg == "..") {
        return Err(NEEDS_HOST);
    }
    Ok(PathBuf::from(normalized))
}

fn read_bounded_utf8(path: &Path, max_bytes: u64) -> Result<Option<String>, &'static str> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(_) => return Err(NEEDS_HOST),
    };
    if is_symlink_or_reparse(&lmeta) || !lmeta.is_file() || lmeta.len() > max_bytes {
        return Err(NEEDS_HOST);
    }
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(_) => return Err(NEEDS_HOST),
    };
    let fmeta = file.metadata().map_err(|_| NEEDS_HOST)?;
    if is_symlink_or_reparse(&fmeta) || !fmeta.is_file() || fmeta.len() > max_bytes {
        return Err(NEEDS_HOST);
    }
    let mut bytes = Vec::with_capacity((fmeta.len() as usize).min(16 * 1024));
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| NEEDS_HOST)?;
    if bytes.len() as u64 > max_bytes {
        return Err(NEEDS_HOST);
    }
    String::from_utf8(bytes).map(Some).map_err(|_| NEEDS_HOST)
}

fn resolve_dir_target(base: &Path, target: &str) -> Result<PathBuf, &'static str> {
    let resolved = base.join(target);
    let meta = fs::symlink_metadata(&resolved).map_err(|_| NEEDS_HOST)?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(NEEDS_HOST);
    }
    fs::canonicalize(&resolved).map_err(|_| NEEDS_HOST)
}

fn resolve_commondir(git_dir: &Path) -> Result<PathBuf, &'static str> {
    let Some(raw) = read_bounded_utf8(&git_dir.join("commondir"), MAX_GITDIR_FILE_BYTES)? else {
        return Ok(git_dir.to_path_buf());
    };
    let rel = raw.trim();
    if rel.is_empty() || rel.chars().any(char::is_control) {
        return Err(NEEDS_HOST);
    }
    resolve_dir_target(git_dir, rel)
}

fn resolve_git_marker(
    parent_dir: &Path,
    marker: &Path,
    meta: &Metadata,
) -> Result<(PathBuf, PathBuf), &'static str> {
    if is_symlink_or_reparse(meta) {
        return Err(NEEDS_HOST);
    }
    let git_dir = if meta.is_dir() {
        marker.to_path_buf()
    } else if meta.is_file() {
        let raw = read_bounded_utf8(marker, MAX_GITDIR_FILE_BYTES)?.ok_or(NEEDS_HOST)?;
        let trimmed = raw.trim_end_matches(['\r', '\n']);
        if trimmed.contains(['\0', '\r', '\n']) {
            return Err(NEEDS_HOST);
        }
        let target = trimmed
            .strip_prefix("gitdir:")
            .ok_or(NEEDS_HOST)?
            .trim_start_matches([' ', '\t']);
        if target.is_empty() || target.chars().any(char::is_control) {
            return Err(NEEDS_HOST);
        }
        resolve_dir_target(parent_dir, target)?
    } else {
        return Err(NEEDS_HOST);
    };
    let common_dir = resolve_commondir(&git_dir)?;
    Ok((git_dir, common_dir))
}

pub(super) fn resolve_repo_dirs(root: &Path) -> Result<Option<RepoDirs>, &'static str> {
    let mut current = Some(root);
    for _ in 0..MAX_ANCESTOR_STEPS {
        let Some(dir) = current else { break };
        let marker = dir.join(".git");
        match fs::symlink_metadata(&marker) {
            Ok(meta) => {
                let (git_dir, common_dir) = resolve_git_marker(dir, &marker, &meta)?;
                return Ok(Some(RepoDirs {
                    work_tree: Some(dir.to_path_buf()),
                    git_dir,
                    common_dir,
                }));
            }
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(_) => return Err(NEEDS_HOST),
        }
        current = dir.parent().filter(|p| *p != dir);
    }
    if current.is_some() {
        // Exceeded ancestor depth bound without reaching filesystem root; fail closed.
        return Err(NEEDS_HOST);
    }

    if let (Ok(head), Ok(cfg)) = (
        fs::symlink_metadata(root.join("HEAD")),
        fs::symlink_metadata(root.join("config")),
    ) && !is_symlink_or_reparse(&head)
        && head.is_file()
        && !is_symlink_or_reparse(&cfg)
        && cfg.is_file()
    {
        return Ok(Some(RepoDirs {
            work_tree: None,
            git_dir: root.to_path_buf(),
            common_dir: resolve_commondir(root)?,
        }));
    }
    Ok(None)
}

fn config_has_filter_or_include(content: &str) -> bool {
    let bytes = content.as_bytes();
    let len = bytes.len();
    let (mut i, mut in_quotes, mut at_stmt_start) = (0usize, false, true);

    while i < len {
        let b = bytes[i];
        if b == b'\n' || b == b'\r' {
            in_quotes = false;
            at_stmt_start = true;
            i += 1;
        } else if !in_quotes && (b == b'#' || b == b';') {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
        } else if b == b'\\' && i + 1 < len {
            if bytes[i + 1] == b'\r' && i + 2 < len && bytes[i + 2] == b'\n' {
                i += 3;
            } else {
                i += if bytes[i + 1].is_ascii() { 2 } else { 1 };
            }
        } else if b == b'"' {
            in_quotes = !in_quotes;
            at_stmt_start = false;
            i += 1;
        } else if !in_quotes && at_stmt_start && matches!(b, b' ' | b'\t') {
            i += 1;
        } else if !in_quotes && at_stmt_start && b == b'[' {
            i += 1;
            while i < len && matches!(bytes[i], b' ' | b'\t') {
                i += 1;
            }
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                i += 1;
            }
            let sec = &content[start..i];
            if sec.eq_ignore_ascii_case("filter")
                || sec.eq_ignore_ascii_case("include")
                || sec.eq_ignore_ascii_case("includeif")
            {
                return true;
            }
            let mut sub_quotes = false;
            while i < len && bytes[i] != b'\n' {
                if bytes[i] == b'\\' && i + 1 < len && bytes[i + 1] != b'\n' {
                    i += if bytes[i + 1].is_ascii() { 2 } else { 1 };
                    continue;
                }
                if bytes[i] == b'"' {
                    sub_quotes = !sub_quotes;
                } else if !sub_quotes && bytes[i] == b']' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            at_stmt_start = true;
        } else {
            at_stmt_start = false;
            i += 1;
        }
    }
    false
}

/// Delegates repositories that define repo-local filters, config includes, or
/// submodules to the normal host service.
pub(super) fn ensure_safe_repo_config(dirs: &RepoDirs) -> Result<(), &'static str> {
    for cfg in [
        dirs.common_dir.join("config"),
        dirs.git_dir.join("config.worktree"),
    ] {
        if let Some(text) = read_bounded_utf8(&cfg, MAX_CONFIG_BYTES)?
            && config_has_filter_or_include(&text)
        {
            return Err(NEEDS_HOST);
        }
    }
    let check_absent = |path: PathBuf| match fs::symlink_metadata(path) {
        Ok(_) => Err(NEEDS_HOST),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(()),
        Err(_) => Err(NEEDS_HOST),
    };
    check_absent(dirs.common_dir.join("modules"))?;
    if let Some(wt) = dirs.work_tree.as_deref() {
        check_absent(wt.join(".gitmodules"))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Safe executable resolution and per-repo PATH sanitization
// ---------------------------------------------------------------------------

fn collect_excluded_keys(root: &Path, dirs: Option<&RepoDirs>, is_windows: bool) -> Vec<String> {
    let mut keys = Vec::new();
    push_excluded_path(&mut keys, root, is_windows);
    if let Some(repo) = dirs {
        if let Some(wt) = repo.work_tree.as_deref() {
            push_excluded_path(&mut keys, wt, is_windows);
        }
        push_excluded_path(&mut keys, &repo.git_dir, is_windows);
        push_excluded_path(&mut keys, &repo.common_dir, is_windows);
        if repo
            .common_dir
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(".git"))
            && let Some(main_root) = repo.common_dir.parent()
            && main_root.parent().is_some()
        {
            push_excluded_path(&mut keys, main_root, is_windows);
        }
    }
    keys
}

fn push_excluded_path(keys: &mut Vec<String>, path: &Path, is_windows: bool) {
    for candidate in [Some(path.to_path_buf()), fs::canonicalize(path).ok()]
        .into_iter()
        .flatten()
    {
        if let Some(raw) = candidate.to_str() {
            let key = path_key_for(raw, is_windows);
            if !key.is_empty() && !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
}

fn windows_runnable_exts(pathext: Option<&str>) -> Vec<&'static str> {
    let raw = pathext
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(".COM;.EXE");
    let mut out = Vec::new();
    for item in raw.split(';') {
        let ext = item.trim();
        let native = if ext.eq_ignore_ascii_case(".exe") {
            Some(".exe")
        } else if ext.eq_ignore_ascii_case(".com") {
            Some(".com")
        } else {
            None
        };
        if let Some(native) = native
            && !out.contains(&native)
        {
            out.push(native);
        }
    }
    out
}

fn parse_safe_path_dirs(raw: &str, is_windows: bool) -> Vec<String> {
    let sep = if is_windows { ';' } else { ':' };
    raw.split(sep)
        .filter_map(|entry| {
            let trimmed = entry.trim();
            let cleaned = if is_windows
                && trimmed.len() >= 2
                && trimmed.starts_with('"')
                && trimmed.ends_with('"')
            {
                trimmed[1..trimmed.len() - 1].trim()
            } else {
                trimmed
            };
            let ok = !cleaned.is_empty()
                && !cleaned.chars().any(char::is_control)
                && !cleaned.split(['/', '\\']).any(|seg| seg == "..")
                && if is_windows {
                    !cleaned.contains('"')
                        && !cleaned.starts_with(r"\\")
                        && !cleaned.starts_with("//")
                        && !cleaned.starts_with(r"\??\")
                        && is_windows_drive_abs(cleaned)
                } else {
                    cleaned.starts_with('/')
                };
            ok.then(|| cleaned.to_owned())
        })
        .collect()
}

fn is_path_excluded(raw: &str, excluded: &[String], is_windows: bool) -> bool {
    let lex = path_key_for(raw, is_windows);
    if excluded.iter().any(|b| within_key_for(b, &lex, is_windows)) {
        return true;
    }
    if let Ok(canon) = fs::canonicalize(raw)
        && let Some(canon_str) = canon.to_str()
    {
        let key = path_key_for(canon_str, is_windows);
        return excluded.iter().any(|b| within_key_for(b, &key, is_windows));
    }
    false
}

fn is_runnable_git_file(path: &Path, is_windows: bool) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    if is_windows {
        if meta.len() == 0 {
            return false;
        }
        let Ok(canon) = fs::canonicalize(path) else {
            return false;
        };
        let Some(canon_str) = canon.to_str() else {
            return false;
        };
        let base = canon_str
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("");
        return match base.rfind('.') {
            Some(pos) if pos > 0 => {
                base[pos..].eq_ignore_ascii_case(".exe") || base[pos..].eq_ignore_ascii_case(".com")
            }
            _ => false,
        };
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if (meta.permissions().mode() & 0o111) == 0 {
            return false;
        }
    }
    true
}

fn resolve_git_executable(
    path_env: &str,
    pathext_env: Option<&str>,
    excluded: &[String],
    is_windows: bool,
) -> Option<PathBuf> {
    let names = if is_windows {
        windows_runnable_exts(pathext_env)
            .into_iter()
            .map(|ext| format!("git{ext}"))
            .collect::<Vec<_>>()
    } else {
        vec!["git".to_owned()]
    };
    for dir in parse_safe_path_dirs(path_env, is_windows) {
        if is_path_excluded(&dir, excluded, is_windows) {
            continue;
        }
        for name in &names {
            let candidate = Path::new(&dir).join(name);
            let Some(cand_str) = candidate.to_str() else {
                continue;
            };
            if is_path_excluded(cand_str, excluded, is_windows)
                || !is_runnable_git_file(&candidate, is_windows)
            {
                continue;
            }
            let Ok(canon) = fs::canonicalize(&candidate) else {
                continue;
            };
            let Some(canon_str) = canon.to_str() else {
                continue;
            };
            if excluded
                .iter()
                .any(|base| within_key_for(base, &path_key_for(canon_str, is_windows), is_windows))
            {
                continue;
            }
            return Some(candidate);
        }
    }
    None
}

fn sanitize_path_env(path_env: &str, excluded: &[String], is_windows: bool) -> String {
    let sep = if is_windows { ";" } else { ":" };
    parse_safe_path_dirs(path_env, is_windows)
        .into_iter()
        .filter(|dir| !is_path_excluded(dir, excluded, is_windows))
        .collect::<Vec<_>>()
        .join(sep)
}

fn build_read_only_git_command(
    root: &Path,
    args: &[&str],
    extra_config: &[&str],
    extra_env: &[(&str, &str)],
    has_stdin: bool,
) -> Result<Command, &'static str> {
    if BLOCKED_GIT_ENV
        .iter()
        .any(|k| std::env::var_os(k).is_some())
    {
        return Err(NEEDS_HOST);
    }
    if args.is_empty()
        || args.iter().any(|a| a.contains('\0'))
        || extra_config.iter().any(|c| c.contains('\0'))
    {
        return Err(NEEDS_HOST);
    }
    let is_windows = cfg!(windows);
    let effective_root = validate_and_normalize_root(root, is_windows)?;
    if !fs::metadata(&effective_root).is_ok_and(|m| m.is_dir()) {
        return Err(NEEDS_HOST);
    }

    let repo_dirs = resolve_repo_dirs(&effective_root)?;
    if args.first() != Some(&"check-ignore")
        && let Some(dirs) = repo_dirs.as_ref()
    {
        ensure_safe_repo_config(dirs)?;
    }

    let excluded = collect_excluded_keys(&effective_root, repo_dirs.as_ref(), is_windows);
    let path_env = std::env::var("PATH").map_err(|_| NEEDS_HOST)?;
    let pathext_env = match std::env::var("PATHEXT") {
        Ok(val) => Some(val),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => return Err(NEEDS_HOST),
    };

    let git_exe = resolve_git_executable(&path_env, pathext_env.as_deref(), &excluded, is_windows)
        .ok_or(NEEDS_HOST)?;
    let safe_cwd = git_exe
        .parent()
        .filter(|dir| fs::metadata(dir).is_ok_and(|m| m.is_dir()))
        .ok_or(NEEDS_HOST)?;
    let safe_path = sanitize_path_env(&path_env, &excluded, is_windows);

    let mut cmd = Command::new(&git_exe);
    // Start git in its own directory and always disable optional locks so index/watch state
    // can never be modified by a read-only files query.
    cmd.current_dir(safe_cwd)
        .arg("-C")
        .arg(&effective_root)
        .arg("--no-pager")
        .arg("--no-optional-locks");
    for pair in BASE_CONFIG_OVERRIDES.iter().chain(extra_config.iter()) {
        cmd.arg("-c").arg(pair);
    }
    cmd.args(args)
        .stdin(if has_stdin {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for key in REMOVED_CHILD_ENV {
        cmd.env_remove(key);
    }
    for (key, value) in FIXED_CHILD_ENV.iter().chain(extra_env.iter()) {
        cmd.env(key, value);
    }
    cmd.env("GIT_EDITOR", "true");
    cmd.env("PATH", &safe_path);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }

    Ok(cmd)
}

// ---------------------------------------------------------------------------
// Bounded synchronous process execution
// ---------------------------------------------------------------------------

enum StreamRead {
    Done(Vec<u8>),
    Truncated(Vec<u8>),
    IoError,
}

fn read_bounded_stream<R: Read>(mut reader: R, max_bytes: usize, keep_partial: bool) -> StreamRead {
    let mut out = Vec::new();
    let mut chunk = [0u8; READ_CHUNK_BYTES];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return StreamRead::Done(out),
            Ok(n) => {
                if out.len().saturating_add(n) > max_bytes {
                    if keep_partial {
                        let space = max_bytes.saturating_sub(out.len());
                        out.extend_from_slice(&chunk[..space]);
                    }
                    return StreamRead::Truncated(out);
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return StreamRead::IoError,
        }
    }
}

struct ChildGuard {
    child: Child,
    #[cfg(windows)]
    job: Option<crate::pty::windows_job::WindowsJobGroup>,
    cached_status: Option<ExitStatus>,
    reaped: bool,
}

impl ChildGuard {
    fn spawn(cmd: &mut Command) -> Result<Self, &'static str> {
        #[allow(unused_mut)]
        let mut child = cmd.spawn().map_err(|_| NEEDS_HOST)?;
        #[allow(unused_mut)]
        let (mut cached_status, mut reaped) = (None, false);

        #[cfg(windows)]
        let job = {
            use std::os::windows::io::AsRawHandle;
            let job = match crate::pty::windows_job::WindowsJobGroup::create() {
                Ok(job) => job,
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(NEEDS_HOST);
                }
            };
            match job.assign_process(child.as_raw_handle()) {
                Ok(()) => Some(job),
                Err(_) => match child.try_wait() {
                    Ok(Some(status)) => {
                        cached_status = Some(status);
                        reaped = true;
                        None
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(NEEDS_HOST);
                    }
                },
            }
        };

        Ok(Self {
            child,
            #[cfg(windows)]
            job,
            cached_status,
            reaped,
        })
    }

    fn wait_until(&mut self, deadline: Instant) -> Option<ExitStatus> {
        if let Some(status) = self.cached_status.take() {
            return Some(status);
        }
        if self.reaped {
            return None;
        }
        let status = wait_child_until(&mut self.child, deadline);
        if status.is_some() {
            self.reaped = true;
        }
        status
    }

    fn terminate_and_reap(&mut self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.reaped {
            self.terminate_and_reap();
        }
    }
}

#[cfg(windows)]
fn wait_child_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    if let Ok(Some(status)) = child.try_wait() {
        return Some(status);
    }
    let wait_ms = deadline
        .saturating_duration_since(Instant::now())
        .as_millis()
        .min((u32::MAX - 1) as u128) as u32;
    if wait_ms > 0 {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: `child` owns a live Windows process handle for this call.
        if unsafe { WaitForSingleObject(child.as_raw_handle(), wait_ms) } == WAIT_OBJECT_0 {
            return child.wait().ok();
        }
    }
    child.try_wait().ok().flatten()
}

#[cfg(not(windows))]
fn wait_child_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    let mut sleep_ms = 1u64;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return child.try_wait().ok().flatten();
        }
        thread::sleep(remaining.min(Duration::from_millis(sleep_ms)));
        sleep_ms = (sleep_ms * 2).min(15);
    }
}

fn wait_reader(rx: &Receiver<StreamRead>, deadline: Instant) -> Option<StreamRead> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(outcome) => return Some(outcome),
            Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => continue,
            Err(_) => return None,
        }
    }
}

fn capture_git_bytes(
    cmd: &mut Command,
    stdin_bytes: Option<Vec<u8>>,
    max_bytes: usize,
    keep_partial_on_overflow: bool,
) -> Result<GitBytesOutput, &'static str> {
    let mut guard = ChildGuard::spawn(cmd)?;
    let stdout_pipe = guard.child.stdout.take().ok_or(NEEDS_HOST)?;
    let stdin_pipe = guard.child.stdin.take();

    let writer = match (stdin_pipe, stdin_bytes) {
        (Some(mut pipe), Some(data)) => Some(thread::spawn(move || {
            let _ = pipe.write_all(&data);
            drop(pipe);
        })),
        _ => None,
    };

    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let _ = tx.send(read_bounded_stream(
            stdout_pipe,
            max_bytes,
            keep_partial_on_overflow,
        ));
    });

    let deadline = Instant::now() + COMMAND_TIMEOUT;
    let outcome = wait_reader(&rx, deadline);
    match outcome {
        Some(StreamRead::Done(bytes)) => {
            let Some(status) = guard.wait_until(deadline) else {
                guard.terminate_and_reap();
                let _ = reader.join();
                if let Some(w) = writer {
                    let _ = w.join();
                }
                return Err(NEEDS_HOST);
            };
            let _ = reader.join();
            if let Some(w) = writer {
                let _ = w.join();
            }
            Ok(GitBytesOutput {
                code: status.code(),
                stdout: bytes,
                truncated: false,
            })
        }
        Some(StreamRead::Truncated(bytes)) if keep_partial_on_overflow => {
            guard.terminate_and_reap();
            let _ = reader.join();
            if let Some(w) = writer {
                let _ = w.join();
            }
            Ok(GitBytesOutput {
                code: Some(0),
                stdout: bytes,
                truncated: true,
            })
        }
        _ => {
            guard.terminate_and_reap();
            let _ = reader.join();
            if let Some(w) = writer {
                let _ = w.join();
            }
            Err(NEEDS_HOST)
        }
    }
}

fn capture_git(
    cmd: &mut Command,
    stdin_bytes: Option<Vec<u8>>,
    keep_partial_on_overflow: bool,
) -> Result<GitExecOutput, &'static str> {
    let raw = capture_git_bytes(cmd, stdin_bytes, MAX_STDOUT_BYTES, keep_partial_on_overflow)?;
    let stdout = if raw.truncated {
        String::from_utf8_lossy(&raw.stdout).into_owned()
    } else {
        String::from_utf8(raw.stdout).map_err(|_| NEEDS_HOST)?
    };
    Ok(GitExecOutput {
        code: raw.code,
        stdout,
        truncated: raw.truncated,
    })
}

pub(super) fn run_git_ro(root: &Path, args: &[&str]) -> Result<String, &'static str> {
    let mut cmd = build_read_only_git_command(root, args, &[], &[], false)?;
    let out = capture_git(&mut cmd, None, false)?;
    if out.code == Some(0) && !out.truncated {
        Ok(out.stdout)
    } else {
        Err(NEEDS_HOST)
    }
}

pub(super) fn run_git_ro_status(
    root: &Path,
    args: &[&str],
    keep_partial_on_overflow: bool,
) -> Result<GitExecOutput, &'static str> {
    let mut cmd = build_read_only_git_command(root, args, &[], &[], false)?;
    capture_git(&mut cmd, None, keep_partial_on_overflow)
}

pub(super) fn run_git_ro_bytes_bounded(
    root: &Path,
    args: &[&str],
    extra_config: &[&str],
    extra_env: &[(&str, &str)],
    max_bytes: usize,
    keep_partial_on_overflow: bool,
) -> Result<GitBytesOutput, &'static str> {
    let mut cmd = build_read_only_git_command(root, args, extra_config, extra_env, false)?;
    capture_git_bytes(&mut cmd, None, max_bytes, keep_partial_on_overflow)
}

pub(super) fn run_git_check_ignore(
    root: &Path,
    paths: &[&str],
) -> Result<Option<String>, &'static str> {
    if paths.is_empty() {
        return Ok(Some(String::new()));
    }
    if paths
        .iter()
        .any(|p| p.is_empty() || p.starts_with(':') || p.contains('\0'))
    {
        return Err(NEEDS_HOST);
    }
    let mut cmd =
        build_read_only_git_command(root, &["check-ignore", "-z", "--stdin"], &[], &[], true)?;
    let input: Vec<u8> = paths.iter().flat_map(|s| s.bytes().chain([0])).collect();
    let out = capture_git(&mut cmd, Some(input), false)?;
    match out.code {
        Some(0 | 1) => Ok(Some(out.stdout)),
        _ => Ok(None),
    }
}

// ---------------------------------------------------------------------------
// Repository root resolution & untracked line counting
// ---------------------------------------------------------------------------

pub(super) struct ResolvedGitRepo {
    pub canon_repo: PathBuf,
    pub workspace_prefix: Option<String>,
}

fn normalize_fs_path(value: &str) -> String {
    let s = value.replace('\\', "/");
    let b = s.as_bytes();
    if b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && b[2..].iter().all(|&c| c == b'/')
    {
        return format!("{}:/", b[0] as char);
    }
    if !b.is_empty() && b.iter().all(|&c| c == b'/') {
        return "/".to_owned();
    }
    s.trim_end_matches('/').to_owned()
}

fn strip_fs_prefix<'a>(path: &'a str, base: &str, ignore_case: bool) -> Option<&'a str> {
    if !ignore_case {
        return path.strip_prefix(base);
    }
    let mut chars = path.char_indices().peekable();
    for bch in base.chars() {
        let (_, pch) = chars.next()?;
        if !bch.to_lowercase().eq(pch.to_lowercase()) {
            return None;
        }
    }
    Some(match chars.peek() {
        Some(&(idx, _)) => &path[idx..],
        None => "",
    })
}

pub(super) fn resolve_git_toplevel(
    canonical_root: &CanonicalRoot,
) -> Result<Option<ResolvedGitRepo>, &'static str> {
    // A plain directory has no changes to inspect. Configuration injected
    // by an editor or launcher only matters if we will actually consult Git.
    // Explicit repository paths can supply a worktree without a .git marker.
    let Some(dirs) = resolve_repo_dirs(&canonical_root.path)? else {
        if ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR"]
            .iter()
            .any(|key| std::env::var_os(key).is_some())
        {
            return Err(NEEDS_HOST);
        }
        return Ok(None);
    };
    if BLOCKED_GIT_ENV
        .iter()
        .any(|k| std::env::var_os(k).is_some())
    {
        return Err(NEEDS_HOST);
    }
    ensure_safe_repo_config(&dirs)?;

    let rev_out = run_git_ro(
        &canonical_root.path,
        &[
            "rev-parse",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ],
    )?;
    let trimmed = rev_out.trim_end_matches(['\r', '\n']);
    let mut lines = trimmed
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l));
    let (Some(repo_raw), Some(git_raw), Some(common_raw), None) =
        (lines.next(), lines.next(), lines.next(), lines.next())
    else {
        return Err(NEEDS_HOST);
    };
    if repo_raw.is_empty() || git_raw.is_empty() || common_raw.is_empty() {
        return Err(NEEDS_HOST);
    }
    let repo_path = PathBuf::from(repo_raw);
    let git_dir = PathBuf::from(git_raw);
    let common_dir = if Path::new(common_raw).is_absolute() {
        PathBuf::from(common_raw)
    } else {
        canonical_root.path.join(common_raw)
    };
    if !repo_path.is_absolute()
        || !git_dir.is_absolute()
        || !fs::metadata(&git_dir).is_ok_and(|m| m.is_dir())
        || !fs::metadata(&common_dir).is_ok_and(|m| m.is_dir())
    {
        return Err(NEEDS_HOST);
    }
    let canon_repo = fs::canonicalize(&repo_path).map_err(|_| NEEDS_HOST)?;
    let root_display = super::outside::canonical_display(&canonical_root.path);
    let norm_repo = normalize_fs_path(repo_raw);
    let norm_root = normalize_fs_path(&root_display);
    let ignore_case = cfg!(windows);
    let same = if ignore_case {
        norm_repo.to_lowercase() == norm_root.to_lowercase()
    } else {
        norm_repo == norm_root
    };
    let workspace_prefix = if same {
        if canonical_root.path != canon_repo {
            return Err(NEEDS_HOST);
        }
        None
    } else {
        let base = if norm_repo.ends_with('/') {
            norm_repo
        } else {
            format!("{norm_repo}/")
        };
        let rel = strip_fs_prefix(&norm_root, &base, ignore_case).ok_or(NEEDS_HOST)?;
        if rel.is_empty()
            || canonical_root.path == canon_repo
            || !canonical_root.path.starts_with(&canon_repo)
        {
            return Err(NEEDS_HOST);
        }
        Some(rel.to_owned())
    };
    Ok(Some(ResolvedGitRepo {
        canon_repo,
        workspace_prefix,
    }))
}

fn collect_untracked_within_budget<'a>(
    porcelain: &'a str,
    submodules: &HashSet<&str>,
) -> Option<Vec<&'a str>> {
    let mut eligible = Vec::new();
    for rec in porcelain.split('\0') {
        if let Some(path) = rec.strip_prefix("? ")
            && !path.is_empty()
            && !path.ends_with('/')
            && !submodules.contains(path)
        {
            if eligible.len() >= UNTRACKED_LINE_COUNT_LIMIT {
                return None;
            }
            eligible.push(path);
        }
    }
    (!eligible.is_empty()).then_some(eligible)
}

fn count_single_untracked_file(
    canon_repo: &Path,
    rel: &str,
    dir_cache: &mut HashMap<PathBuf, Option<PathBuf>>,
) -> Option<u64> {
    if rel.is_empty() || rel.contains('\0') || rel.contains('\\') || rel.ends_with('/') {
        return None;
    }
    let mut joined = canon_repo.to_path_buf();
    let mut had_part = false;
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(part) => {
                joined.push(part);
                had_part = true;
            }
            _ => return None,
        }
    }
    if !had_part {
        return None;
    }
    let (parent, file_name) = (joined.parent()?, joined.file_name()?);
    if !dir_cache.contains_key(parent) {
        let resolved = fs::canonicalize(parent)
            .ok()
            .filter(|dir| dir.starts_with(canon_repo));
        dir_cache.insert(parent.to_path_buf(), resolved);
    }
    let target = dir_cache.get(parent)?.as_deref()?.join(file_name);
    let pre = fs::symlink_metadata(&target).ok()?;
    if is_symlink_or_reparse(&pre) || !pre.is_file() || pre.len() > UNTRACKED_LINE_COUNT_MAX_BYTES {
        return None;
    }
    if pre.len() == 0 {
        return Some(0);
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
    let file = opts.open(&target).ok()?;
    let stat = file.metadata().ok()?;
    if is_symlink_or_reparse(&stat)
        || !stat.is_file()
        || stat.len() > UNTRACKED_LINE_COUNT_MAX_BYTES
    {
        return None;
    }
    if stat.len() == 0 {
        return Some(0);
    }
    let mut buf = Vec::with_capacity(stat.len() as usize);
    file.take(UNTRACKED_LINE_COUNT_MAX_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.is_empty() {
        return Some(0);
    }
    if buf.len() as u64 > UNTRACKED_LINE_COUNT_MAX_BYTES
        || buf[..buf.len().min(BINARY_PROBE_BYTES)].contains(&0)
    {
        return None;
    }
    let mut lines = buf.iter().filter(|&&b| b == b'\n').count() as u64;
    if buf.last().is_some_and(|&b| b != b'\n') {
        lines += 1;
    }
    Some(lines)
}

fn count_untracked_file_lines<'a>(
    canon_repo: &Path,
    paths: &[&'a str],
) -> HashMap<&'a str, Option<u64>> {
    let mut dir_cache = HashMap::new();
    let mut out = HashMap::with_capacity(paths.len());
    for &rel in paths {
        out.insert(
            rel,
            count_single_untracked_file(canon_repo, rel, &mut dir_cache),
        );
    }
    out
}

pub(super) struct ReadChangesResult {
    pub branch: Option<String>,
    pub oid: Option<String>,
    pub changed_count: u32,
    pub workspace_prefix: Option<String>,
    pub files: Vec<crate::git::ChangedFile>,
}

fn read_git_changes_internal(
    canonical_root: &CanonicalRoot,
) -> Result<Option<ReadChangesResult>, &'static str> {
    let Some(repo) = resolve_git_toplevel(canonical_root)? else {
        return Ok(None);
    };
    let porcelain = run_git_ro(
        &canonical_root.path,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
        ],
    )?;
    let snap = crate::git::parse_status_snapshot(&porcelain, None);
    let unborn = snap.status.oid.is_none();
    let has_tracked_changes = snap
        .status
        .staged
        .saturating_add(snap.status.unstaged)
        .saturating_add(snap.status.conflicted)
        > 0;

    let initial_numstat = if !unborn && has_tracked_changes {
        Some(run_git_ro(
            &canonical_root.path,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "-z",
                "-M",
                "--numstat",
                "HEAD",
                "--",
            ],
        )?)
    } else {
        None
    };
    let mut changes = crate::git::parse_changes_snapshot(
        &porcelain,
        Some(GIT_CHANGES_LIMIT),
        initial_numstat.as_deref(),
    );
    if unborn
        && changes
            .files
            .iter()
            .any(|f| f.status != "untracked" && f.status != "conflicted")
    {
        let staged_numstat = run_git_ro(
            &canonical_root.path,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "-z",
                "-M",
                "--numstat",
                "--cached",
                "--",
            ],
        )?;
        changes = crate::git::parse_changes_snapshot(
            &porcelain,
            Some(GIT_CHANGES_LIMIT),
            Some(&staged_numstat),
        );
    }

    if changes.files.iter().any(|f| f.status == "untracked") {
        let submodules: HashSet<&str> = changes.submodules.iter().map(String::as_str).collect();
        if let Some(eligible) = collect_untracked_within_budget(&porcelain, &submodules) {
            let counts = count_untracked_file_lines(&repo.canon_repo, &eligible);
            for file in &mut changes.files {
                if file.status == "untracked"
                    && !submodules.contains(file.path.as_str())
                    && let Some(Some(lines)) = counts.get(file.path.as_str())
                {
                    file.insertions = Some(*lines);
                    file.deletions = Some(0);
                }
            }
        }
    }

    Ok(Some(ReadChangesResult {
        branch: snap.status.branch,
        oid: snap.status.oid,
        changed_count: snap.changed_count,
        workspace_prefix: repo.workspace_prefix,
        files: changes.files,
    }))
}

fn is_wire_change_status(status: &str) -> bool {
    matches!(
        status,
        "added"
            | "modified"
            | "deleted"
            | "renamed"
            | "copied"
            | "typechange"
            | "untracked"
            | "conflicted"
    )
}

fn project_changes_wire(raw: &[crate::git::ChangedFile]) -> Value {
    let mut files = Vec::new();
    let mut truncated = false;
    for item in raw {
        if !is_safe_path(&item.path) || !is_wire_change_status(item.status) {
            continue;
        }
        if files.len() >= MAX_CHANGES_ENTRIES {
            truncated = true;
            break;
        }
        let old_path = item
            .old_path
            .as_deref()
            .filter(|old| is_safe_path(old))
            .map(str::to_owned);
        files.push(json!({
            "path": item.path,
            "oldPath": old_path,
            "status": item.status,
            "insertions": item.insertions,
            "deletions": item.deletions,
        }));
    }
    json!({
        "files": files,
        "truncated": truncated,
    })
}

/// Native read-only handler for `action: "changes"`, mirroring `live-files.ts` and
/// `src/agent-host/git/service.ts` (`changes`).
pub(super) fn handle_changes(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &[], &["root"])?;
    let target_root =
        roots::resolve_target_root(profile, base, workspace_root, project, body.get("root"))?;
    let canonical_root = validate_root(&target_root)?;
    let Some(result) = read_git_changes_internal(&canonical_root)? else {
        return Ok(json!({
            "files": [],
            "truncated": false,
        }));
    };
    Ok(project_changes_wire(&result.files))
}

fn launcher_roots(paths: &[String]) -> Vec<Value> {
    let mut rows: Vec<(String, bool)> = Vec::new();
    let cmp_rows = |a: &(String, bool), b: &(String, bool)| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.starts_with('.').cmp(&b.0.starts_with('.')))
            .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
            .then_with(|| a.0.cmp(&b.0))
    };
    for path in paths {
        let (name, folder) = match path.find('/') {
            Some(slash) => (&path[..slash], slash > 0),
            None => (path.as_str(), false),
        };
        if rows.iter().any(|(existing, _)| existing == name) || !is_safe_path(name) {
            continue;
        }
        let item = (name.to_owned(), folder);
        if rows.len() == 4 && cmp_rows(&item, &rows[3]).is_ge() {
            continue;
        }
        rows.push(item);
        rows.sort_by(cmp_rows);
        if rows.len() > 4 {
            rows.pop();
        }
    }
    rows.into_iter()
        .map(|(name, folder)| json!({ "name": name, "folder": folder }))
        .collect()
}

/// Native read-only handler for `action: "launcher"`, mirroring `live-files.ts`.
pub(super) fn handle_launcher(
    workspace_root: &Path,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &[], &[])?;
    let canonical_root = validate_root(workspace_root)?;

    let mut branch: Option<String> = None;
    let mut clean = false;
    let mut changes: Vec<Value> = Vec::new();

    if let Some(git_res) = read_git_changes_internal(&canonical_root)? {
        let raw_branch = git_res
            .branch
            .as_deref()
            .or_else(|| git_res.oid.as_deref().map(|o| &o[..o.len().min(7)]));
        branch = raw_branch
            .and_then(|b| safe_display_text(b, 256))
            .map(redact_log_text);
        clean = git_res.changed_count == 0;
        if !clean {
            let prefix = match git_res.workspace_prefix.as_deref() {
                None => String::new(),
                Some(rel) => {
                    if !is_safe_path(rel) {
                        return Err("operation_restricted");
                    }
                    format!("{rel}/")
                }
            };
            for file in &git_res.files {
                if !is_safe_path(&file.path) || !file.path.starts_with(&prefix) {
                    continue;
                }
                let trimmed = &file.path[prefix.len()..];
                if !is_safe_path(trimmed) || !is_wire_change_status(file.status) {
                    continue;
                }
                changes.push(json!({
                    "path": trimmed,
                    "oldPath": Value::Null,
                    "status": file.status,
                    "insertions": file.insertions,
                    "deletions": file.deletions,
                }));
                if changes.len() == 4 {
                    break;
                }
            }
        }
    }

    let roots = if changes.is_empty() {
        let listed = super::list_project_tree(
            &canonical_root,
            FILE_LIST_LIMIT,
            FOLDER_LIMIT,
            MAX_WALK_DEPTH,
        )?;
        launcher_roots(&listed.paths)
    } else {
        Vec::new()
    };

    Ok(json!({
        "branch": branch,
        "clean": clean,
        "changes": changes,
        "roots": roots,
    }))
}
