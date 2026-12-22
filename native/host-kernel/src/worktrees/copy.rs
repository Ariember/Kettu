//! Local untracked file copying (`.worktreeinclude` + project `copy` entries) for new worktrees.
//! Enforces strict realpath containment on both source reads and component-by-component worktree
//! directory creation so neither source symlinks nor pre-existing worktree symlinks can escape.

use crate::host_paths::{
    canonicalize_path, dirname_for_platform, is_absolute_for_platform, join_path, resolve_path,
    strip_windows_prefix,
};
use crate::js_text::{cmp_utf16, trim_js};
use crate::process_status::os_error_code;
use crate::worktrees::{inside_root, is_symlink_or_junction, validate_platform};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::Path;

const INCLUDE_FILE: &str = ".worktreeinclude";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CopySkipped {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanCopyInput {
    project_path: String,
    #[serde(default)]
    extra: Vec<String>,
    platform: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlanCopyOutput {
    ok: bool,
    candidates: Vec<String>,
    skipped: Vec<CopySkipped>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_message: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApplyCopyInput {
    project_path: String,
    worktree_path: String,
    #[serde(default)]
    candidates: Vec<String>,
    #[serde(default)]
    tracked: Vec<String>,
    platform: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ApplyCopyOutput {
    ok: bool,
    copied: Vec<String>,
    skipped: Vec<CopySkipped>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_message: Option<String>,
}

pub fn run(method: &str, input: Value) -> Result<Value, String> {
    match method {
        "worktrees.planCopyLocalFiles" => {
            let req: PlanCopyInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = plan_copy_local_files(&req, is_windows);
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        "worktrees.applyCopyLocalFiles" => {
            let req: ApplyCopyInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = apply_copy_local_files(&req, is_windows);
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        _ => Err(format!("unsupported worktrees copy operation: {method}")),
    }
}

fn parse_worktree_include(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|line| trim_js(line.strip_suffix('\r').unwrap_or(line)))
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

fn check_include_entry(entry: &str, is_windows: bool) -> Result<String, &'static str> {
    if entry.contains('\0') {
        return Err("contains a NUL character");
    }
    if entry.bytes().any(|b| matches!(b, b'*' | b'?' | b'[')) {
        return Err("globs are not supported");
    }
    let slashed = if is_windows {
        entry.replace('\\', "/")
    } else {
        entry.to_owned()
    };
    if is_absolute_for_platform(entry, is_windows) || slashed.starts_with('/') {
        return Err("absolute paths are not allowed");
    }
    if is_windows && slashed.contains(':') {
        return Err("contains \":\"");
    }
    let parts: Vec<&str> = slashed
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.contains(&"..") {
        return Err("\"..\" is not allowed");
    }
    if parts.is_empty() {
        return Err("names the project itself");
    }
    if parts[0].eq_ignore_ascii_case(".git") {
        return Err("names git metadata");
    }
    Ok(parts.join("/"))
}

fn join_rel(root: &str, rel: &str, is_windows: bool) -> String {
    if rel.is_empty() {
        return root.to_string();
    }
    let mut out = root.to_string();
    for part in rel.split('/') {
        out = join_path(&out, part, is_windows);
    }
    out
}

fn is_missing_error(err: &io::Error) -> bool {
    matches!(os_error_code(err), "ENOENT" | "ENOTDIR")
}

fn plan_copy_local_files(req: &PlanCopyInput, is_windows: bool) -> PlanCopyOutput {
    let include_path = join_path(&req.project_path, INCLUDE_FILE, is_windows);
    let mut entries = match fs::read_to_string(&include_path) {
        Ok(content) => parse_worktree_include(&content),
        Err(err) if is_missing_error(&err) => Vec::new(),
        Err(err) => {
            let code = os_error_code(&err);
            return PlanCopyOutput {
                ok: false,
                candidates: Vec::new(),
                skipped: Vec::new(),
                error_code: Some(code.to_string()),
                error_message: Some(format!("Could not read .worktreeinclude ({code})")),
            };
        }
    };
    entries.extend(req.extra.iter().cloned());

    let project_canon = canonicalize_path(&req.project_path, is_windows)
        .unwrap_or_else(|| resolve_path(&req.project_path, "", is_windows));

    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    let mut skipped = Vec::new();

    for entry in entries {
        let rel = match check_include_entry(&entry, is_windows) {
            Ok(rel) => rel,
            Err(reason) => {
                skipped.push(CopySkipped {
                    path: entry,
                    reason: reason.to_string(),
                });
                continue;
            }
        };
        if !seen.insert(rel.clone()) {
            continue;
        }
        let source = join_rel(&project_canon, &rel, is_windows);
        let real = match fs::canonicalize(&source) {
            Ok(path) => {
                let raw = path.to_string_lossy().into_owned();
                if is_windows {
                    strip_windows_prefix(&raw)
                } else {
                    raw
                }
            }
            Err(err) if is_missing_error(&err) => {
                skipped.push(CopySkipped {
                    path: rel,
                    reason: "does not exist".to_string(),
                });
                continue;
            }
            Err(err) => {
                let code = os_error_code(&err);
                return PlanCopyOutput {
                    ok: false,
                    candidates: Vec::new(),
                    skipped: Vec::new(),
                    error_code: Some(code.to_string()),
                    error_message: Some(format!("Could not resolve copy source ({code})")),
                };
            }
        };
        if !inside_root(&project_canon, &real, is_windows) {
            skipped.push(CopySkipped {
                path: rel,
                reason: "resolves outside the project".to_string(),
            });
            continue;
        }
        candidates.push(rel);
    }

    PlanCopyOutput {
        ok: true,
        candidates,
        skipped,
        error_code: None,
        error_message: None,
    }
}

struct CopyContext<'a> {
    is_windows: bool,
    project: String,
    worktree: String,
    tracked: &'a HashSet<String>,
    copied: Vec<String>,
    skipped: Vec<CopySkipped>,
}

fn apply_copy_local_files(req: &ApplyCopyInput, is_windows: bool) -> ApplyCopyOutput {
    let project = canonicalize_path(&req.project_path, is_windows)
        .unwrap_or_else(|| resolve_path(&req.project_path, "", is_windows));
    let worktree = canonicalize_path(&req.worktree_path, is_windows)
        .unwrap_or_else(|| resolve_path(&req.worktree_path, "", is_windows));
    let tracked: HashSet<String> = req.tracked.iter().cloned().collect();

    let mut ctx = CopyContext {
        is_windows,
        project,
        worktree,
        tracked: &tracked,
        copied: Vec::new(),
        skipped: Vec::new(),
    };

    for rel in &req.candidates {
        if let Err(err) = copy_node(&mut ctx, rel) {
            let code = os_error_code(&err);
            return ApplyCopyOutput {
                ok: false,
                copied: ctx.copied,
                skipped: ctx.skipped,
                error_code: Some(code.to_string()),
                error_message: Some(format!("Could not copy local file ({code})")),
            };
        }
    }

    ApplyCopyOutput {
        ok: true,
        copied: ctx.copied,
        skipped: ctx.skipped,
        error_code: None,
        error_message: None,
    }
}

fn copy_node(ctx: &mut CopyContext<'_>, rel: &str) -> io::Result<()> {
    let source_str = join_rel(&ctx.project, rel, ctx.is_windows);
    let target_str = join_rel(&ctx.worktree, rel, ctx.is_windows);
    let source = Path::new(&source_str);
    let target = Path::new(&target_str);
    let stats = fs::symlink_metadata(source)?;

    if is_symlink_or_junction(source, &stats) {
        return copy_link(ctx, rel, source, target);
    }

    if stats.is_dir() {
        if !ensure_directory(ctx, rel)? {
            return Ok(());
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.eq_ignore_ascii_case(".git") {
                continue;
            }
            names.push(name);
        }
        names.sort_by(|a, b| cmp_utf16(a, b));
        for name in names {
            let child_rel = format!("{rel}/{name}");
            copy_node(ctx, &child_rel)?;
        }
        return Ok(());
    }

    if !stats.is_file() {
        ctx.skipped.push(CopySkipped {
            path: rel.to_string(),
            reason: "not a regular file".to_string(),
        });
        return Ok(());
    }

    if ctx.tracked.contains(rel) {
        ctx.skipped.push(CopySkipped {
            path: rel.to_string(),
            reason: "tracked by git".to_string(),
        });
        return Ok(());
    }

    let parent = match rel.rfind('/') {
        Some(idx) => &rel[..idx],
        None => "",
    };
    if !ensure_directory(ctx, parent)? {
        return Ok(());
    }

    match copy_file_excl(source, target) {
        Ok(()) => {
            ctx.copied.push(rel.to_string());
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            ctx.skipped.push(CopySkipped {
                path: rel.to_string(),
                reason: "already exists in the worktree".to_string(),
            });
            Ok(())
        }
        Err(err) => Err(err),
    }
}

fn copy_link(ctx: &mut CopyContext<'_>, rel: &str, source: &Path, target: &Path) -> io::Result<()> {
    let Ok(resolved_pb) = fs::canonicalize(source) else {
        ctx.skipped.push(CopySkipped {
            path: rel.to_string(),
            reason: "broken symbolic link".to_string(),
        });
        return Ok(());
    };
    let resolved_raw = resolved_pb.to_string_lossy().into_owned();
    let resolved = if ctx.is_windows {
        strip_windows_prefix(&resolved_raw)
    } else {
        resolved_raw
    };
    if !inside_root(&ctx.project, &resolved, ctx.is_windows) {
        ctx.skipped.push(CopySkipped {
            path: rel.to_string(),
            reason: "symbolic link to outside the project".to_string(),
        });
        return Ok(());
    }

    let link_target = fs::read_link(source)?;
    let link_text_raw = link_target.to_string_lossy().into_owned();
    let link_text = if ctx.is_windows {
        strip_windows_prefix(&link_text_raw)
    } else {
        link_text_raw
    };
    let target_str = target.to_string_lossy();
    let target_dir = dirname_for_platform(&target_str, ctx.is_windows);
    let lexical = resolve_path(&target_dir, &link_text, ctx.is_windows);
    if is_absolute_for_platform(&link_text, ctx.is_windows)
        || !inside_root(&ctx.worktree, &lexical, ctx.is_windows)
    {
        ctx.skipped.push(CopySkipped {
            path: rel.to_string(),
            reason: "symbolic link not relative to the project".to_string(),
        });
        return Ok(());
    }

    let parent = match rel.rfind('/') {
        Some(idx) => &rel[..idx],
        None => "",
    };
    if !ensure_directory(ctx, parent)? {
        return Ok(());
    }

    let target_is_dir = fs::metadata(&resolved_pb).is_ok_and(|meta| meta.is_dir());
    match create_relative_symlink(&link_text, target, target_is_dir) {
        Ok(()) => {
            ctx.copied.push(rel.to_string());
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            ctx.skipped.push(CopySkipped {
                path: rel.to_string(),
                reason: "already exists in the worktree".to_string(),
            });
            Ok(())
        }
        Err(err) if is_symlink_privilege_error(&err) => {
            ctx.skipped.push(CopySkipped {
                path: rel.to_string(),
                reason: "symbolic links cannot be created here".to_string(),
            });
            Ok(())
        }
        Err(err) => Err(err),
    }
}

fn create_relative_symlink(link_text: &str, target: &Path, target_is_dir: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        let _ = target_is_dir;
        std::os::unix::fs::symlink(link_text, target)
    }
    #[cfg(windows)]
    {
        if target_is_dir {
            std::os::windows::fs::symlink_dir(link_text, target)
        } else {
            std::os::windows::fs::symlink_file(link_text, target)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (link_text, target, target_is_dir);
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "symlinks unsupported",
        ))
    }
}

fn is_symlink_privilege_error(err: &io::Error) -> bool {
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(1314 | 5)) {
        // ERROR_PRIVILEGE_NOT_HELD (1314), ERROR_ACCESS_DENIED (5)
        return true;
    }
    #[cfg(unix)]
    if err.raw_os_error() == Some(libc::EPERM) {
        return true;
    }
    err.kind() == io::ErrorKind::PermissionDenied
}

/// Atomically creates `target` with `create_new(true)` (`O_EXCL` / `CREATE_NEW`) so existing files
/// or symlinks at `target` are never overwritten or followed.
pub(crate) fn copy_file_excl(source: &Path, target: &Path) -> io::Result<()> {
    let mut src = fs::File::open(source)?;
    let src_meta = src.metadata()?;
    let mut dst = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    if let Err(err) = io::copy(&mut src, &mut dst) {
        drop(dst);
        let _ = fs::remove_file(target);
        return Err(err);
    }
    #[cfg(unix)]
    {
        let _ = dst.set_permissions(src_meta.permissions());
    }
    #[cfg(not(unix))]
    {
        let _ = src_meta;
    }
    Ok(())
}

/// Ensures `rel` is a real directory strictly inside `ctx.worktree` one component at a time so a
/// pre-existing symlink inside the worktree cannot redirect writes outside it.
fn ensure_directory(ctx: &mut CopyContext<'_>, rel: &str) -> io::Result<bool> {
    if rel.is_empty() {
        return Ok(true);
    }
    let mut current = ctx.worktree.clone();
    let mut walked = String::new();
    for part in rel.split('/') {
        if !walked.is_empty() {
            walked.push('/');
        }
        walked.push_str(part);
        current = join_path(&current, part, ctx.is_windows);
        match fs::create_dir(&current) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
        let Some(real) = canonicalize_path(&current, ctx.is_windows) else {
            ctx.skipped.push(CopySkipped {
                path: rel.to_string(),
                reason: format!("{walked} cannot be resolved in the worktree"),
            });
            return Ok(false);
        };
        let is_real_dir = fs::symlink_metadata(&real)
            .is_ok_and(|meta| !is_symlink_or_junction(Path::new(&real), &meta) && meta.is_dir());
        if !inside_root(&ctx.worktree, &real, ctx.is_windows) || !is_real_dir {
            ctx.skipped.push(CopySkipped {
                path: rel.to_string(),
                reason: format!("{walked} is not a folder inside the worktree"),
            });
            return Ok(false);
        }
        current = real;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kettu-wt-copy-{}-{}-{id}",
                std::process::id(),
                label
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let canon = fs::canonicalize(&dir).unwrap_or(dir);
            let path = if cfg!(windows) {
                PathBuf::from(strip_windows_prefix(&canon.to_string_lossy()))
            } else {
                canon
            };
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn validates_worktree_include_entries() {
        assert_eq!(
            check_include_entry("./config//local.json/", false),
            Ok("config/local.json".to_string())
        );
        assert_eq!(
            check_include_entry("config\\local.json", true),
            Ok("config/local.json".to_string())
        );
        for (entry, win) in [
            ("/etc/passwd", false),
            ("C:\\Windows\\x", true),
            ("\\x", true),
            ("C:x", true),
            ("a.txt:stream", true),
            ("../x", false),
            ("a/../../x", false),
            ("a\\..\\..\\x", true),
            ("a\0b", false),
            ("*.env", false),
            ("config/?", false),
            ("[ab]", false),
            (".", false),
            (".git/config", false),
            (".GIT", true),
        ] {
            assert!(check_include_entry(entry, win).is_err(), "entry={entry}");
        }
    }

    #[test]
    fn copies_untracked_files_skips_tracked_and_existing_without_overwriting() {
        let tmp = TempDir::new("basic");
        let project = tmp.0.join("project");
        let worktree = tmp.0.join("worktree");
        fs::create_dir_all(project.join("config").join("deep")).unwrap();
        fs::create_dir_all(&worktree).unwrap();
        fs::write(
            project.join(".worktreeinclude"),
            "# comment\n.env\nconfig\nmissing.txt\n",
        )
        .unwrap();
        fs::write(project.join(".env"), "KEY=1").unwrap();
        fs::write(project.join("config").join("shared.json"), "{}").unwrap();
        fs::write(
            project.join("config").join("local.json"),
            "{\"local\":true}",
        )
        .unwrap();
        fs::write(project.join("config").join("deep").join("a.txt"), "a").unwrap();
        fs::write(project.join("existing.txt"), "from-project").unwrap();
        fs::write(worktree.join("existing.txt"), "from-worktree").unwrap();

        let is_win = cfg!(windows);
        let plan = plan_copy_local_files(
            &PlanCopyInput {
                project_path: project.to_string_lossy().into_owned(),
                extra: vec![
                    "existing.txt".to_string(),
                    "../escape".to_string(),
                    ".git/config".to_string(),
                ],
                platform: String::new(),
            },
            is_win,
        );
        assert!(plan.ok);
        assert_eq!(plan.candidates, vec![".env", "config", "existing.txt"]);

        let applied = apply_copy_local_files(
            &ApplyCopyInput {
                project_path: project.to_string_lossy().into_owned(),
                worktree_path: worktree.to_string_lossy().into_owned(),
                candidates: plan.candidates,
                tracked: vec!["config/shared.json".to_string()],
                platform: String::new(),
            },
            is_win,
        );
        assert!(applied.ok);
        let mut copied = applied.copied;
        copied.sort();
        assert_eq!(
            copied,
            vec![".env", "config/deep/a.txt", "config/local.json"]
        );
        assert_eq!(
            fs::read_to_string(worktree.join("existing.txt")).unwrap(),
            "from-worktree"
        );
        assert!(
            applied
                .skipped
                .iter()
                .any(|s| s.path == "config/shared.json" && s.reason == "tracked by git")
        );
        assert!(
            applied
                .skipped
                .iter()
                .any(|s| s.path == "existing.txt" && s.reason == "already exists in the worktree")
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_redirect_inside_worktree() {
        let tmp = TempDir::new("redirect");
        let project = tmp.0.join("project");
        let worktree = tmp.0.join("worktree");
        let outside = tmp.0.join("outside");
        fs::create_dir_all(project.join("redirect")).unwrap();
        fs::create_dir_all(&worktree).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(project.join("redirect").join("planted"), "x").unwrap();
        std::os::unix::fs::symlink(&outside, worktree.join("redirect")).unwrap();

        let applied = apply_copy_local_files(
            &ApplyCopyInput {
                project_path: project.to_string_lossy().into_owned(),
                worktree_path: worktree.to_string_lossy().into_owned(),
                candidates: vec!["redirect".to_string()],
                tracked: Vec::new(),
                platform: String::new(),
            },
            false,
        );
        assert!(applied.ok);
        assert!(applied.copied.is_empty());
        assert_eq!(
            applied.skipped,
            vec![CopySkipped {
                path: "redirect".to_string(),
                reason: "redirect is not a folder inside the worktree".to_string(),
            }]
        );
        assert!(!outside.join("planted").exists());
    }
}
