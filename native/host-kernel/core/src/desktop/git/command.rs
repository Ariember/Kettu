//! Bounded Git command runner for desktop services.
//!
//! Reads suppress hooks, prompts and network access. A separately validated
//! write may enable the hooks, signing and transport of that specific verb.

mod safe_config;
mod tools;
pub(super) use tools::{avatar, forge};

use std::cell::RefCell;
use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

const INVALID_REQUEST: &str = "invalid_request";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const PROJECT_UNAVAILABLE: &str = "project_unavailable";
const REQUEST_FAILED: &str = "request_failed";
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_STDOUT_BYTES: usize = 32 * 1024 * 1024;
const READ_CHUNK_BYTES: usize = 16 * 1024;
const MAX_ANCESTOR_STEPS: usize = 64;
const MAX_GITDIR_FILE_BYTES: u64 = 4_096;
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

// The broker runs one request per worker. Keep cancellation scoped to this
// stack so a later write can never inherit a cancelled read.
thread_local! {
    static CANCEL: RefCell<Option<Arc<AtomicU8>>> = const { RefCell::new(None) };
}

pub(super) fn cancellable<T>(cancel: Arc<AtomicU8>, run: impl FnOnce() -> T) -> T {
    let old = CANCEL.replace(Some(cancel));
    let result = run();
    finish_read();
    CANCEL.set(old);
    result
}

pub(super) fn cancelled() -> bool {
    CANCEL.with_borrow(|v| v.as_ref().is_some_and(|v| v.load(Ordering::Acquire) == 1))
}

// Close the cancellation window before the first persistent scan change.
pub(super) fn finish_read() -> bool {
    CANCEL.with_borrow(|flag| {
        flag.as_ref()
            .is_none_or(|v| v.compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire) != Err(1))
    })
}

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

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

// Credential and SSH transport overrides are stripped on local/read commands
// but preserved on explicit network commands so user SSH keys and non-interactive
// askpass helpers keep working.
const NON_NETWORK_REMOVED_ENV: &[&str] =
    &["GIT_ASKPASS", "SSH_ASKPASS", "GIT_SSH", "GIT_SSH_COMMAND"];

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

/// Runs a trusted read-only Git command against `root` via fixed `git -C <root>`.
///
/// Returns raw UTF-8 stdout (including NUL bytes, without trimming). Invalid
/// arguments return `Err("invalid_request")`, repository or environment policy
/// violations return `Err("operation_restricted")`, missing roots return
/// `Err("project_unavailable")`, and runtime failures return `Err("request_failed")`.
pub(super) fn run(root: &Path, args: &[&str]) -> Result<String, &'static str> {
    if let ["check-ignore", "--", paths @ ..] = args {
        if paths.is_empty()
            || paths
                .iter()
                .any(|p| p.is_empty() || p.starts_with(':') || p.contains('\0'))
        {
            return Err(INVALID_REQUEST);
        }
        let mut cmd = build_command(
            root,
            ArgPlan {
                skip_config_overrides: false,
                final_args: vec!["check-ignore".into(), "-z".into(), "--stdin".into()],
            },
            None,
        )?;
        let input = paths.iter().flat_map(|s| s.bytes().chain([0])).collect();
        let output = capture(&mut cmd, Some(input), COMMAND_TIMEOUT, MAX_STDOUT_BYTES)?;
        return match output.status.code() {
            Some(0 | 1) => String::from_utf8(output.stdout).map_err(|_| REQUEST_FAILED),
            _ => Err(REQUEST_FAILED),
        };
    }
    let timeout = match args.first() {
        Some(&"ls-remote") => Duration::from_secs(15),
        Some(&"log") if args.iter().any(|s| s.starts_with("-S")) => Duration::from_secs(90),
        Some(&"log") => Duration::from_secs(30),
        _ => COMMAND_TIMEOUT,
    };
    run_with_limits(root, args, timeout, MAX_STDOUT_BYTES)
}

pub(super) fn run_bytes(root: &Path, args: &[&str]) -> Result<Vec<u8>, &'static str> {
    let mut cmd = build_command(root, validate_and_plan_args(args)?, None)?;
    execute_bounded(&mut cmd, COMMAND_TIMEOUT, MAX_STDOUT_BYTES)
}

fn run_with_limits(
    root: &Path,
    args: &[&str],
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<String, &'static str> {
    let mut cmd = build_command(root, validate_and_plan_args(args)?, None)?;
    String::from_utf8(execute_bounded(&mut cmd, timeout, max_stdout_bytes)?)
        .map_err(|_| REQUEST_FAILED)
}

fn build_command(
    root: &Path,
    plan: ArgPlan,
    explicit_index: Option<&Path>,
) -> Result<Command, &'static str> {
    if BLOCKED_GIT_ENV
        .iter()
        .any(|k| std::env::var_os(k).is_some())
    {
        return Err(OPERATION_RESTRICTED);
    }
    let is_windows = cfg!(windows);
    let effective_root = validate_and_normalize_root(root, is_windows)?;
    if !fs::metadata(&effective_root).is_ok_and(|m| m.is_dir()) {
        return Err(PROJECT_UNAVAILABLE);
    }

    let (verb, next_arg) = parse_plan_verb(&plan.final_args);
    let network = matches!(verb, Some("fetch" | "pull" | "push" | "ls-remote"));
    let hooks = matches!(
        verb,
        Some("commit" | "switch" | "cherry-pick" | "revert" | "push" | "pull")
    ) || (verb == Some("stash") && !matches!(next_arg, Some("list" | "show")));
    let keep_filters = safe_config::allows_repo_filters(verb, next_arg);
    // Ref and tree queries never materialize working files. Checking their
    // config must not read every index and embedded repository on each call.
    let metadata_only = matches!(
        verb,
        Some(
            "symbolic-ref"
                | "rev-parse"
                | "for-each-ref"
                | "ls-tree"
                | "check-ref-format"
                | "merge-base"
                | "show-ref"
        )
    );

    let repo_dirs = resolve_repo_dirs(&effective_root)?;
    let mut filter_overrides: Vec<String> = Vec::new();
    if !plan.skip_config_overrides
        && verb != Some("check-ignore")
        && let Some(dirs) = repo_dirs.as_ref()
    {
        if metadata_only || keep_filters {
            safe_config::verify_repo_config_files(dirs)?;
        } else {
            let names = safe_config::discover_repo_local_filter_names(dirs, explicit_index)?;
            filter_overrides.reserve(names.len() * 4);
            for name in names {
                filter_overrides.push(format!("filter.{name}.clean="));
                filter_overrides.push(format!("filter.{name}.smudge="));
                filter_overrides.push(format!("filter.{name}.process="));
                filter_overrides.push(format!("filter.{name}.required=false"));
            }
        }
    }

    let excluded = collect_excluded_keys(&effective_root, repo_dirs.as_ref(), is_windows);
    let path_env = std::env::var("PATH").map_err(|_| REQUEST_FAILED)?;
    let pathext_env = match std::env::var("PATHEXT") {
        Ok(val) => Some(val),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => return Err(REQUEST_FAILED),
    };

    let git_exe = resolve_git_executable(&path_env, pathext_env.as_deref(), &excluded, is_windows)
        .ok_or(REQUEST_FAILED)?;
    let safe_cwd = git_exe
        .parent()
        .filter(|dir| fs::metadata(dir).is_ok_and(|m| m.is_dir()))
        .ok_or(REQUEST_FAILED)?;
    let safe_path = sanitize_path_env(&path_env, &excluded, is_windows);

    let mut cmd = Command::new(&git_exe);
    // Start git in its own directory rather than the untrusted repo root so
    // Windows DLL and helper lookups cannot hit files inside the repository.
    cmd.current_dir(safe_cwd)
        .arg("-C")
        .arg(&effective_root)
        .arg("--no-pager");
    if !plan.skip_config_overrides {
        for pair in BASE_CONFIG_OVERRIDES {
            if (hooks && pair.starts_with("core.hooksPath="))
                || (network && matches!(*pair, "core.sshCommand=" | "core.askPass="))
            {
                continue;
            }
            cmd.arg("-c").arg(pair);
        }
        for pair in &filter_overrides {
            cmd.arg("-c").arg(pair);
        }
    }
    cmd.args(&plan.final_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for key in REMOVED_CHILD_ENV {
        cmd.env_remove(key);
    }
    if !network {
        for key in NON_NETWORK_REMOVED_ENV {
            cmd.env_remove(key);
        }
    }
    for (key, value) in FIXED_CHILD_ENV {
        if network && matches!(*key, "GIT_ALLOW_PROTOCOL" | "GIT_NO_LAZY_FETCH") {
            continue;
        }
        cmd.env(key, value);
    }
    if !keep_filters {
        cmd.env("GIT_LFS_SKIP_SMUDGE", "1");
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

fn parse_plan_verb(args: &[String]) -> (Option<&str>, Option<&str>) {
    for (idx, tok) in args.iter().enumerate() {
        if tok == "--" {
            return (None, None);
        }
        if tok.starts_with('-') {
            continue;
        }
        let next = args[idx + 1..]
            .iter()
            .take_while(|t| t.as_str() != "--")
            .find(|t| !t.starts_with('-'))
            .map(String::as_str);
        return (Some(tok.as_str()), next);
    }
    (None, None)
}

// Fail closed during preparation before any write process is spawned.
pub(super) struct PreparedWrite {
    command: Command,
    input: Option<Vec<u8>>,
    timeout: Duration,
}

fn check_write_target(root: &Path, verb: &str) -> Result<(), &'static str> {
    let repo = resolve_repo_dirs(root)?;
    if verb == "init" {
        return if repo.is_none()
            && !root
                .join(".git")
                .try_exists()
                .map_err(|_| OPERATION_RESTRICTED)?
        {
            Ok(())
        } else {
            Err(OPERATION_RESTRICTED)
        };
    }
    let dirs = repo.ok_or(OPERATION_RESTRICTED)?;
    if dirs.work_tree.as_deref() != Some(root) {
        return Err(OPERATION_RESTRICTED);
    }
    safe_config::verify_repo_config_files(&dirs)?;
    for name in ["index", "HEAD"] {
        match fs::symlink_metadata(dirs.git_dir.join(name)) {
            Ok(meta) if meta.is_file() && !is_symlink_or_reparse(&meta) => {}
            Err(e) if e.kind() == ErrorKind::NotFound && name == "index" => {}
            _ => return Err(OPERATION_RESTRICTED),
        }
    }
    let config = run(root, &["config", "--null", "--list"])?;
    for line in config.split_terminator('\0') {
        let key = line.split_once('\n').map_or(line, |(key, _)| key);
        match key {
            "core.worktree" | "core.sparsecheckout" | "extensions.partialclone" => {
                return Err(OPERATION_RESTRICTED);
            }
            _ if key.starts_with("merge.") && key.ends_with(".driver") => {
                return Err(OPERATION_RESTRICTED);
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn prepare_write(
    root: &Path,
    plan: super::WritePlan,
) -> Result<PreparedWrite, &'static str> {
    prepare_index_write(root, plan, None)
}

pub(super) fn prepare_index_write(
    root: &Path,
    plan: super::WritePlan,
    index: Option<&Path>,
) -> Result<PreparedWrite, &'static str> {
    let super::WritePlan { mut args, stdin } = plan;
    let verb = args.first().ok_or("invalid_request")?.as_str();
    let allowed = match verb {
        "commit" => stdin
            .as_ref()
            .is_some_and(|v| !v.is_empty() && v.len() <= 3 * 65_536),
        "restore" | "switch" | "init" | "branch" | "cherry-pick" | "revert" | "fetch" | "pull"
        | "add" => stdin.is_none(),
        "read-tree" => index.is_some() && stdin.is_none() && args.len() == 2 && args[1] == "HEAD",
        "update-index" => {
            stdin.is_none()
                && (args
                    .get(1..3)
                    .is_some_and(|p| p == ["--force-remove", "--"])
                    && args.len() > 3
                    || index.is_some()
                        && args
                            .get(1..4)
                            .is_some_and(|p| p == ["--add", "--remove", "--replace"]))
        }
        "reset" => {
            index.is_none()
                && stdin.is_none()
                && args
                    .get(1..4)
                    .is_some_and(|p| p == ["--quiet", "HEAD", "--"])
                && args.len() > 4
        }
        "push" => {
            stdin.is_none()
                && args
                    .iter()
                    .all(|arg| arg != "-f" && !arg.starts_with("--force") && !arg.starts_with('+'))
        }
        "clean" => {
            stdin.is_none() && args.get(1..3).is_some_and(|p| p == ["-f", "--"]) && args.len() > 3
        }
        "rm" => {
            stdin.is_none()
                && (args.get(1..4).is_some_and(|p| p == ["-f", "--quiet", "--"])
                    || args.get(1..6).is_some_and(|p| {
                        p == ["--cached", "--force", "--quiet", "--ignore-unmatch", "--"]
                    }))
        }
        "tag" => stdin.as_ref().is_none_or(|v| v.len() <= 3 * 65_536),
        "stash" => {
            stdin.is_none()
                && matches!(
                    args.get(1).map(String::as_str),
                    Some("push" | "apply" | "pop" | "drop")
                )
        }
        _ => false,
    };
    if !allowed || args.iter().any(|a| a.contains('\0')) {
        return Err("invalid_request");
    }
    check_write_target(root, verb)?;
    let timeout = if matches!(verb, "fetch" | "pull" | "push") {
        Duration::from_secs(120)
    } else {
        Duration::from_secs(60)
    };
    args.insert(0, "--literal-pathspecs".into());
    let mut command = build_command(
        root,
        ArgPlan {
            skip_config_overrides: false,
            final_args: args,
        },
        index,
    )?;
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    command.stderr(Stdio::piped());
    Ok(PreparedWrite {
        command,
        input: stdin,
        timeout,
    })
}

impl PreparedWrite {
    pub(super) fn execute(self) -> Result<(), &'static str> {
        self.execute_logged().map_err(|_| "request_failed")
    }

    pub(super) fn execute_logged(mut self) -> Result<(), String> {
        let output = capture(&mut self.command, self.input, self.timeout, 1024 * 1024)
            .map_err(|_| "Git did not complete within the command limits.".to_owned())?;
        if output.status.success() {
            Ok(())
        } else {
            let log = if output.stderr.is_empty() {
                &output.stdout
            } else {
                &output.stderr
            };
            Err(String::from_utf8_lossy(log).into_owned())
        }
    }
}

// ---------------------------------------------------------------------------
// Root and argument validation
// ---------------------------------------------------------------------------

struct ArgPlan {
    skip_config_overrides: bool,
    final_args: Vec<String>,
}

fn validate_and_normalize_root(root: &Path, is_windows: bool) -> Result<PathBuf, &'static str> {
    let raw = root.to_str().ok_or(OPERATION_RESTRICTED)?;
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return Err(OPERATION_RESTRICTED);
    }
    let normalized = if is_windows {
        let stripped = match raw.strip_prefix(r"\\?\") {
            Some(rest) if is_windows_drive_abs(rest) && rest.len() < 248 => rest,
            Some(_) => return Err(OPERATION_RESTRICTED),
            None => raw,
        };
        if stripped.contains('"')
            || stripped.starts_with(r"\\")
            || stripped.starts_with("//")
            || stripped.starts_with(r"\??\")
            || !is_windows_drive_abs(stripped)
        {
            return Err(OPERATION_RESTRICTED);
        }
        stripped
    } else if raw.starts_with('/') {
        raw
    } else {
        return Err(OPERATION_RESTRICTED);
    };
    if normalized.split(['/', '\\']).any(|seg| seg == "..") {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(PathBuf::from(normalized))
}

fn validate_and_plan_args(args: &[&str]) -> Result<ArgPlan, &'static str> {
    if args.is_empty() || args.iter().any(|a| a.contains('\0')) {
        return Err(INVALID_REQUEST);
    }
    if args == ["--version"] {
        return Ok(ArgPlan {
            skip_config_overrides: true,
            final_args: vec!["--version".to_owned()],
        });
    }

    let mut idx = 0;
    while idx < args.len() && args[idx].starts_with('-') {
        match args[idx] {
            "--literal-pathspecs" | "--no-optional-locks" => idx += 1,
            _ => return Err(INVALID_REQUEST),
        }
    }
    let sub = *args.get(idx).ok_or(INVALID_REQUEST)?;
    let rest = &args[idx + 1..];
    let owned = || args.iter().map(|s| (*s).to_owned()).collect();

    match sub {
        "config" => {
            validate_read_only_config(rest)?;
            Ok(ArgPlan {
                skip_config_overrides: true,
                final_args: owned(),
            })
        }
        "symbolic-ref" => {
            validate_read_only_symbolic_ref(rest)?;
            Ok(ArgPlan {
                skip_config_overrides: false,
                final_args: owned(),
            })
        }
        "diff" | "diff-tree" | "diff-index" | "diff-files" | "show" | "log" => {
            let (mut has_no_ext, mut has_no_tc) = (false, false);
            for &tok in rest.iter().take_while(|&&t| t != "--") {
                if matches!(
                    tok,
                    "--ext-diff" | "--textconv" | "--no-index" | "--output" | "--show-signature"
                ) || tok.starts_with("--output=")
                {
                    return Err(INVALID_REQUEST);
                }
                has_no_ext |= tok == "--no-ext-diff";
                has_no_tc |= tok == "--no-textconv";
            }
            let mut final_args = Vec::with_capacity(args.len() + 2);
            final_args.extend(args[..=idx].iter().map(|s| (*s).to_owned()));
            if !has_no_ext {
                final_args.push("--no-ext-diff".to_owned());
            }
            if !has_no_tc {
                final_args.push("--no-textconv".to_owned());
            }
            final_args.extend(rest.iter().map(|s| (*s).to_owned()));
            Ok(ArgPlan {
                skip_config_overrides: false,
                final_args,
            })
        }
        "cat-file" => {
            if rest
                .iter()
                .take_while(|&&t| t != "--")
                .any(|&t| t == "--textconv")
            {
                return Err(INVALID_REQUEST);
            }
            Ok(ArgPlan {
                skip_config_overrides: false,
                final_args: owned(),
            })
        }
        "rev-list" => {
            if rest
                .iter()
                .take_while(|&&t| t != "--")
                .any(|&t| t == "--show-signature")
            {
                return Err(INVALID_REQUEST);
            }
            Ok(ArgPlan {
                skip_config_overrides: false,
                final_args: owned(),
            })
        }
        "stash"
            if rest.first() == Some(&"list")
                && rest[1..].iter().all(|arg| {
                    *arg == "-z" || arg.starts_with("--format=") || arg.starts_with("--max-count=")
                }) =>
        {
            Ok(ArgPlan {
                skip_config_overrides: false,
                final_args: owned(),
            })
        }
        "ls-remote"
            if !rest
                .iter()
                .any(|a| a.starts_with("--upload-pack") || a.starts_with("--exec")) =>
        {
            Ok(ArgPlan {
                skip_config_overrides: false,
                final_args: owned(),
            })
        }
        "status" | "rev-parse" | "for-each-ref" | "ls-tree" | "ls-files" | "check-attr"
        | "check-ref-format" | "merge-base" | "show-ref" => Ok(ArgPlan {
            skip_config_overrides: false,
            final_args: owned(),
        }),
        _ => Err(INVALID_REQUEST),
    }
}

fn validate_read_only_config(rest: &[&str]) -> Result<(), &'static str> {
    let (mut has_mode, mut is_list, mut positional, mut after_sep) = (false, false, 0usize, false);
    for &tok in rest {
        if !after_sep && tok == "--" {
            after_sep = true;
            continue;
        }
        if !after_sep && tok.starts_with('-') {
            match tok {
                "-l" | "--list" => {
                    has_mode = true;
                    is_list = true;
                }
                "--get" | "--get-all" | "--get-regexp" => has_mode = true,
                "-z" | "--null" | "--includes" | "--no-includes" | "--local" | "--global"
                | "--system" | "--worktree" | "--show-origin" | "--show-scope" | "--name-only"
                | "--bool" | "--int" | "--bool-or-int" | "--path" => {}
                _ => return Err(INVALID_REQUEST),
            }
        } else {
            positional += 1;
        }
    }
    if !has_mode || (is_list && positional != 0) || (!is_list && positional != 1 && positional != 2)
    {
        return Err(INVALID_REQUEST);
    }
    Ok(())
}

fn validate_read_only_symbolic_ref(rest: &[&str]) -> Result<(), &'static str> {
    let (mut positional, mut after_sep) = (0usize, false);
    for &tok in rest {
        if !after_sep && tok == "--" {
            after_sep = true;
            continue;
        }
        if !after_sep && tok.starts_with('-') {
            match tok {
                "-q" | "--quiet" | "--short" | "--recurse" | "--no-recurse" => {}
                _ => return Err(INVALID_REQUEST),
            }
        } else {
            positional += 1;
        }
    }
    (positional == 1).then_some(()).ok_or(INVALID_REQUEST)
}

// ---------------------------------------------------------------------------
// Worktree resolution and fail-closed repo-local config guard
// ---------------------------------------------------------------------------

struct RepoDirs {
    work_tree: Option<PathBuf>,
    git_dir: PathBuf,
    common_dir: PathBuf,
}

fn resolve_repo_dirs(root: &Path) -> Result<Option<RepoDirs>, &'static str> {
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
            Err(_) => return Err(OPERATION_RESTRICTED),
        }
        current = dir.parent().filter(|p| *p != dir);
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

fn resolve_git_marker(
    parent_dir: &Path,
    marker: &Path,
    meta: &Metadata,
) -> Result<(PathBuf, PathBuf), &'static str> {
    if is_symlink_or_reparse(meta) {
        return Err(OPERATION_RESTRICTED);
    }
    let git_dir = if meta.is_dir() {
        marker.to_path_buf()
    } else if meta.is_file() {
        let raw = read_bounded_utf8(marker, MAX_GITDIR_FILE_BYTES)?.ok_or(OPERATION_RESTRICTED)?;
        let trimmed = raw.trim_end_matches(['\r', '\n']);
        if trimmed.contains(['\0', '\r', '\n']) {
            return Err(OPERATION_RESTRICTED);
        }
        let target = trimmed
            .strip_prefix("gitdir:")
            .ok_or(OPERATION_RESTRICTED)?
            .trim_start_matches([' ', '\t']);
        if target.is_empty() || target.chars().any(char::is_control) {
            return Err(OPERATION_RESTRICTED);
        }
        resolve_dir_target(parent_dir, target)?
    } else {
        return Err(OPERATION_RESTRICTED);
    };
    let common_dir = resolve_commondir(&git_dir)?;
    Ok((git_dir, common_dir))
}

fn resolve_commondir(git_dir: &Path) -> Result<PathBuf, &'static str> {
    let Some(raw) = read_bounded_utf8(&git_dir.join("commondir"), MAX_GITDIR_FILE_BYTES)? else {
        return Ok(git_dir.to_path_buf());
    };
    let rel = raw.trim();
    if rel.is_empty() || rel.chars().any(char::is_control) {
        return Err(OPERATION_RESTRICTED);
    }
    resolve_dir_target(git_dir, rel)
}

fn resolve_dir_target(base: &Path, target: &str) -> Result<PathBuf, &'static str> {
    let resolved = base.join(target);
    let meta = fs::symlink_metadata(&resolved).map_err(|_| OPERATION_RESTRICTED)?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(OPERATION_RESTRICTED);
    }
    fs::canonicalize(&resolved).map_err(|_| OPERATION_RESTRICTED)
}

// (filter/include/submodule inspection lives in `command::safe_config`)

pub(super) fn read_bounded_utf8(
    path: &Path,
    max_bytes: u64,
) -> Result<Option<String>, &'static str> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(_) => return Err(OPERATION_RESTRICTED),
    };
    if is_symlink_or_reparse(&lmeta) || !lmeta.is_file() || lmeta.len() > max_bytes {
        return Err(OPERATION_RESTRICTED);
    }
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(_) => return Err(REQUEST_FAILED),
    };
    let fmeta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if is_symlink_or_reparse(&fmeta) || !fmeta.is_file() || fmeta.len() > max_bytes {
        return Err(OPERATION_RESTRICTED);
    }
    let mut bytes = Vec::with_capacity((fmeta.len() as usize).min(16 * 1024));
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > max_bytes {
        return Err(OPERATION_RESTRICTED);
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| REQUEST_FAILED)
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
            let key = path_key_str(raw, is_windows);
            if !key.is_empty() && !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
}

fn resolve_git_executable(
    path_env: &str,
    pathext_env: Option<&str>,
    excluded: &[String],
    is_windows: bool,
) -> Option<PathBuf> {
    resolve_executable("git", path_env, pathext_env, excluded, is_windows)
}

fn resolve_executable(
    tool: &str,
    path_env: &str,
    pathext_env: Option<&str>,
    excluded: &[String],
    is_windows: bool,
) -> Option<PathBuf> {
    let names = if is_windows {
        windows_runnable_exts(pathext_env)
            .into_iter()
            .map(|ext| format!("{tool}{ext}"))
            .collect::<Vec<_>>()
    } else {
        vec![tool.to_owned()]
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
                .any(|base| within_key(base, &path_key_str(canon_str, is_windows), is_windows))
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

fn is_path_excluded(raw: &str, excluded: &[String], is_windows: bool) -> bool {
    let lex = path_key_str(raw, is_windows);
    if excluded.iter().any(|b| within_key(b, &lex, is_windows)) {
        return true;
    }
    if let Ok(canon) = fs::canonicalize(raw)
        && let Some(canon_str) = canon.to_str()
    {
        let key = path_key_str(canon_str, is_windows);
        return excluded.iter().any(|b| within_key(b, &key, is_windows));
    }
    false
}

fn within_key(base: &str, candidate: &str, is_windows: bool) -> bool {
    if candidate == base {
        return true;
    }
    let sep = if is_windows { b'\\' } else { b'/' };
    if base.as_bytes().last() == Some(&sep) {
        candidate.starts_with(base)
    } else {
        candidate.len() > base.len()
            && candidate.starts_with(base)
            && candidate.as_bytes()[base.len()] == sep
    }
}

fn path_key_str(raw: &str, is_windows: bool) -> String {
    if is_windows {
        let stripped = if raw.len() >= 8
            && raw.as_bytes()[..4] == *b"\\\\?\\"
            && raw.as_bytes()[4..8].eq_ignore_ascii_case(b"UNC\\")
        {
            format!(r"\\{}", &raw[8..])
        } else {
            raw.strip_prefix(r"\\?\").unwrap_or(raw).to_owned()
        }
        .replace('/', "\\");
        let root_len = if is_windows_drive_abs(&stripped) {
            3
        } else {
            0
        };
        let mut end = stripped.len();
        while end > root_len && stripped.as_bytes()[end - 1] == b'\\' {
            end -= 1;
        }
        stripped[..end].to_lowercase()
    } else {
        let trimmed = raw.trim_end_matches('/');
        if trimmed.is_empty() && raw.starts_with('/') {
            "/".to_owned()
        } else {
            trimmed.to_owned()
        }
    }
}

fn is_windows_drive_abs(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn is_symlink_or_reparse(meta: &Metadata) -> bool {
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

// ---------------------------------------------------------------------------
// Bounded synchronous process execution
// ---------------------------------------------------------------------------

enum ReadOutcome {
    Done(Vec<u8>),
    TooLarge,
    IoError,
}

fn read_bounded_stream<R: Read>(mut reader: R, max_bytes: usize) -> ReadOutcome {
    let mut out = Vec::new();
    let mut chunk = [0u8; READ_CHUNK_BYTES];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return ReadOutcome::Done(out),
            Ok(n) => {
                if out.len().saturating_add(n) > max_bytes {
                    return ReadOutcome::TooLarge;
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return ReadOutcome::IoError,
        }
    }
}

fn wait_reader_outcome(rx: &Receiver<ReadOutcome>, deadline: Instant) -> Option<ReadOutcome> {
    loop {
        if cancelled() {
            return None;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let wait = if CANCEL.with_borrow(Option::is_some) {
            remaining.min(Duration::from_millis(40))
        } else {
            remaining
        };
        match rx.recv_timeout(wait) {
            Ok(outcome) => return Some(outcome),
            Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => continue,
            Err(_) => return None,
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
        let mut child = cmd.spawn().map_err(|_| REQUEST_FAILED)?;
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
                    return Err(REQUEST_FAILED);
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
                        return Err(REQUEST_FAILED);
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

fn execute_bounded(
    cmd: &mut Command,
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<Vec<u8>, &'static str> {
    let output = capture(cmd, None, timeout, max_stdout_bytes)?;
    if !output.status.success() {
        return Err(REQUEST_FAILED);
    }
    Ok(output.stdout)
}

struct Captured {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn reader(
    pipe: impl Read + Send + 'static,
    limit: usize,
) -> Result<Receiver<ReadOutcome>, &'static str> {
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("kettu-git-read".to_owned())
        .spawn(move || {
            let _ = tx.send(read_bounded_stream(pipe, limit));
        })
        .map_err(|_| REQUEST_FAILED)?;
    Ok(rx)
}

fn collect(rx: &Receiver<ReadOutcome>, deadline: Instant) -> Result<Vec<u8>, &'static str> {
    match wait_reader_outcome(rx, deadline) {
        Some(ReadOutcome::Done(bytes)) => Ok(bytes),
        _ => Err(REQUEST_FAILED),
    }
}

fn capture(
    cmd: &mut Command,
    input: Option<Vec<u8>>,
    timeout: Duration,
    limit: usize,
) -> Result<Captured, &'static str> {
    if cancelled() {
        return Err("cancelled");
    }
    let deadline = Instant::now() + timeout;
    cmd.stdout(Stdio::piped());
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut guard = ChildGuard::spawn(cmd)?;
    let stdout = reader(guard.child.stdout.take().ok_or(REQUEST_FAILED)?, limit)?;
    let stderr = guard
        .child
        .stderr
        .take()
        .map(|pipe| reader(pipe, 1024 * 1024))
        .transpose()?;
    let writer = if let Some(input) = input {
        let mut pipe = guard.child.stdin.take().ok_or(REQUEST_FAILED)?;
        let (tx, rx) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("kettu-git-stdin".into())
            .spawn(move || {
                let _ = tx.send(pipe.write_all(&input));
            })
            .map_err(|_| REQUEST_FAILED)?;
        Some(rx)
    } else {
        None
    };
    let stdout = collect(&stdout, deadline)?;
    let stderr = stderr
        .as_ref()
        .map(|rx| collect(rx, deadline))
        .transpose()?
        .unwrap_or_default();
    let status = guard.wait_until(deadline).ok_or(REQUEST_FAILED)?;
    if status.success()
        && let Some(writer) = writer
    {
        writer
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| REQUEST_FAILED)?
            .map_err(|_| REQUEST_FAILED)?;
    }
    Ok(Captured {
        status,
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "kettu-git-cmd-test-{}-{}-{id}",
                std::process::id(),
                label
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_exec(path: &Path, body: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, body).expect("write file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(path).expect("metadata").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(path, perms).expect("chmod +x");
        }
    }

    #[test]
    fn validates_read_only_args_and_injects_safe_diff_flags() {
        assert!(
            validate_and_plan_args(&["--version"])
                .unwrap()
                .skip_config_overrides
        );
        assert!(
            validate_and_plan_args(&["config", "-z", "--list"])
                .unwrap()
                .skip_config_overrides
        );
        assert_eq!(
            validate_and_plan_args(&["diff", "--shortstat", "HEAD", "--"])
                .unwrap()
                .final_args,
            vec![
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--shortstat",
                "HEAD",
                "--"
            ]
        );
        assert!(
            validate_and_plan_args(&[
                "--literal-pathspecs",
                "ls-tree",
                "-z",
                "-l",
                "HEAD",
                "--",
                "a[0].txt"
            ])
            .is_ok()
        );
        assert!(validate_and_plan_args(&["symbolic-ref", "--quiet", "HEAD"]).is_ok());

        for bad in [
            &[][..],
            &["commit", "-m", "x"],
            &["push", "origin", "main"],
            &["fetch"],
            &["-C", "/other", "status"],
            &["-c", "core.fsmonitor=evil", "status"],
            &["--git-dir=/tmp/x", "status"],
            &["--exec-path=/tmp/x", "status"],
            &["-p", "status"],
            &["config", "user.name", "x"],
            &["config", "--add", "a.b", "1"],
            &["config", "--list", "extra"],
            &["config", "-f", "/etc/passwd", "--list"],
            &["symbolic-ref", "HEAD", "refs/heads/x"],
            &["symbolic-ref", "-d", "HEAD"],
            &["diff", "--ext-diff", "HEAD"],
            &["diff", "--textconv", "HEAD"],
            &["diff", "--no-index", "a", "b"],
            &["diff", "--output=out.txt", "HEAD"],
            &["cat-file", "--textconv", "HEAD:a"],
            &["status", "bad\0arg"],
        ] {
            assert_eq!(
                validate_and_plan_args(bad).err(),
                Some(INVALID_REQUEST),
                "bad: {bad:?}"
            );
        }
    }

    #[test]
    fn validates_and_normalizes_root_paths() {
        assert_eq!(
            validate_and_normalize_root(Path::new(r"C:\repo"), true),
            Ok(PathBuf::from(r"C:\repo"))
        );
        assert_eq!(
            validate_and_normalize_root(Path::new(r"\\?\C:\repo"), true),
            Ok(PathBuf::from(r"C:\repo"))
        );
        assert_eq!(
            validate_and_normalize_root(Path::new(r"\\server\share\repo"), true),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            validate_and_normalize_root(Path::new(r"\\.\pipe\git"), true),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            validate_and_normalize_root(Path::new(r"C:\repo\..\other"), true),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            validate_and_normalize_root(Path::new("relative"), true),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            validate_and_normalize_root(Path::new("/tmp/repo"), false),
            Ok(PathBuf::from("/tmp/repo"))
        );
        assert_eq!(
            validate_and_normalize_root(Path::new("/tmp/bad\0repo"), false),
            Err(OPERATION_RESTRICTED)
        );
    }

    #[test]
    fn resolves_git_safely_skipping_malicious_repo_and_relative_path_entries() {
        let tmp = TempDir::new("resolve");
        let (repo, repo_sub, safe_bin) = (
            tmp.0.join("repo"),
            tmp.0.join("repo").join("sub"),
            tmp.0.join("safe-bin"),
        );
        fs::create_dir_all(&repo_sub).unwrap();
        fs::create_dir_all(&safe_bin).unwrap();

        let is_windows = cfg!(windows);
        if is_windows {
            write_exec(&repo.join("git.exe"), b"MZ-evil-root");
            write_exec(&repo_sub.join("git.exe"), b"MZ-evil-sub");
            write_exec(&safe_bin.join("git.cmd"), b"@echo off\r\n");
            write_exec(&safe_bin.join("git.exe"), b"MZ-safe");
        } else {
            write_exec(&repo.join("git"), b"#!/bin/sh\n");
            write_exec(&repo_sub.join("git"), b"#!/bin/sh\n");
            write_exec(&safe_bin.join("git"), b"#!/bin/sh\n");
        }

        let sep = if is_windows { ";" } else { ":" };
        let path_env = [
            "",
            ".",
            "relative-bin",
            repo.to_str().unwrap(),
            repo_sub.to_str().unwrap(),
            safe_bin.to_str().unwrap(),
        ]
        .join(sep);

        let mut excluded = collect_excluded_keys(&repo_sub, None, is_windows);
        push_excluded_path(&mut excluded, &repo, is_windows);

        let found =
            resolve_git_executable(&path_env, Some(".BAT;.CMD;.EXE"), &excluded, is_windows)
                .expect("safe git should be found");
        assert_eq!(
            found,
            safe_bin.join(if is_windows { "git.exe" } else { "git" })
        );
        assert_eq!(
            resolve_git_executable(&path_env, Some(".BAT;.CMD"), &excluded, true),
            None
        );
        assert_eq!(
            sanitize_path_env(&path_env, &excluded, is_windows),
            safe_bin.to_str().unwrap()
        );
    }

    #[test]
    fn ref_metadata_never_reads_the_index_but_working_file_reads_must_validate_it() {
        let tmp = TempDir::new("ref-metadata");
        let repo = tmp.0.join("repo");
        let marker = repo.join(".git");
        fs::create_dir_all(&marker).unwrap();
        fs::write(marker.join("config"), "[core]\n\tbare = false\n").unwrap();
        fs::write(marker.join("index"), b"truncated").unwrap();
        let plan = |verb| build_command(&repo, validate_and_plan_args(&[verb]).unwrap(), None);
        assert!(plan("for-each-ref").is_ok());
        assert!(plan("rev-parse").is_ok());
        assert!(matches!(plan("status"), Err(OPERATION_RESTRICTED)));
    }

    #[test]
    fn honors_worktrees_and_neutralizes_repo_local_filters_or_includes() {
        let tmp = TempDir::new("worktree-guard");
        let main_git = tmp.0.join("main").join(".git");
        let wt_root = tmp.0.join("wt");
        let wt_git = main_git.join("worktrees").join("wt");

        fs::create_dir_all(&wt_git).unwrap();
        fs::create_dir_all(wt_root.join("nested")).unwrap();
        fs::write(
            wt_root.join(".git"),
            format!("gitdir: {}\n", wt_git.to_str().unwrap()),
        )
        .unwrap();
        fs::write(wt_git.join("commondir"), "../..\n").unwrap();
        fs::write(
            main_git.join("config"),
            "[core]\n\trepositoryformatversion = 0\n# [filter \"c\"]\n",
        )
        .unwrap();

        let dirs = resolve_repo_dirs(&wt_root.join("nested")).unwrap().unwrap();
        assert_eq!(dirs.work_tree.as_deref(), Some(wt_root.as_path()));
        assert_eq!(
            safe_config::discover_repo_local_filter_names(&dirs, None),
            Ok(Vec::new())
        );

        fs::write(
            wt_git.join("config.worktree"),
            "[filter \"evil\"]\n\tclean = calc\n",
        )
        .unwrap();
        assert_eq!(
            safe_config::discover_repo_local_filter_names(&dirs, None),
            Ok(vec!["evil".to_owned()])
        );

        fs::write(wt_git.join("x.cfg"), "[filter \"fromInc\"]\n\tsmudge = x\n").unwrap();
        fs::write(
            wt_git.join("config.worktree"),
            "[includeIf \"gitdir:/x/\"]\n\tpath = x.cfg\n",
        )
        .unwrap();
        assert_eq!(
            safe_config::discover_repo_local_filter_names(&dirs, None),
            Ok(vec!["fromInc".to_owned()])
        );
    }

    #[test]
    fn preserves_ssh_and_askpass_env_only_on_network_commands() {
        let tmp = TempDir::new("net-env");
        let repo = tmp.0.join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            repo.join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n",
        )
        .unwrap();

        let Some(_) = resolve_git_executable(
            &std::env::var("PATH").unwrap_or_default(),
            std::env::var("PATHEXT").ok().as_deref(),
            &[],
            cfg!(windows),
        ) else {
            return;
        };

        let read_cmd = build_command(
            &repo,
            ArgPlan {
                skip_config_overrides: false,
                final_args: vec!["status".into()],
            },
            None,
        )
        .unwrap();
        let read_envs: Vec<_> = read_cmd.get_envs().collect();
        for key in NON_NETWORK_REMOVED_ENV {
            assert!(
                read_envs
                    .iter()
                    .any(|(k, v)| k.to_str() == Some(*key) && v.is_none()),
                "read command must strip {key}"
            );
        }
        assert!(
            read_envs
                .iter()
                .any(|(k, v)| k.to_str() == Some("GIT_LFS_SKIP_SMUDGE") && v.is_some())
        );

        let net_cmd = build_command(
            &repo,
            ArgPlan {
                skip_config_overrides: false,
                final_args: vec!["fetch".into(), "--prune".into()],
            },
            None,
        )
        .unwrap();
        let net_envs: Vec<_> = net_cmd.get_envs().collect();
        for key in NON_NETWORK_REMOVED_ENV {
            assert!(
                !net_envs
                    .iter()
                    .any(|(k, v)| k.to_str() == Some(*key) && v.is_none()),
                "network command must preserve {key}"
            );
        }
        assert!(
            net_envs
                .iter()
                .any(|(k, v)| k.to_str() == Some("GIT_TERMINAL_PROMPT")
                    && v.and_then(|s| s.to_str()) == Some("0"))
        );
    }

    #[test]
    fn enforces_stdout_size_limit_preserves_nul_and_enforces_reader_timeout() {
        match read_bounded_stream(Cursor::new(b"a\0b \n"), 5) {
            ReadOutcome::Done(bytes) => assert_eq!(bytes, b"a\0b \n"),
            _ => panic!("exact limit should succeed"),
        }
        assert!(matches!(
            read_bounded_stream(Cursor::new(b"123456"), 5),
            ReadOutcome::TooLarge
        ));

        let (tx, rx) = mpsc::sync_channel::<ReadOutcome>(1);
        let sleeper = thread::spawn(move || {
            thread::sleep(Duration::from_millis(120));
            let _ = tx.send(ReadOutcome::Done(Vec::new()));
        });
        assert!(wait_reader_outcome(&rx, Instant::now() + Duration::from_millis(15)).is_none());
        let _ = sleeper.join();
    }

    #[test]
    fn runs_real_git_with_worktree_nul_output_and_neutralized_repo_config() {
        let tmp = TempDir::new("real-git");
        let Some(git_bin) = resolve_git_executable(
            &std::env::var("PATH").unwrap_or_default(),
            std::env::var("PATHEXT").ok().as_deref(),
            &[],
            cfg!(windows),
        ) else {
            return;
        };

        let repo = tmp.0.join("repo");
        let empty_cfg = tmp.0.join("empty.gitconfig");
        fs::create_dir_all(&repo).unwrap();
        fs::write(&empty_cfg, "").unwrap();

        let git_setup = |dir: &Path, args: &[&str]| {
            let status = Command::new(&git_bin)
                .current_dir(dir)
                .args(args)
                .env("GIT_CONFIG_GLOBAL", &empty_cfg)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("spawn git for test setup");
            assert!(status.success(), "git setup failed: {args:?}");
        };

        git_setup(&repo, &["init", "-b", "main"]);
        git_setup(&repo, &["config", "user.name", "Test"]);
        git_setup(&repo, &["config", "user.email", "test@example.com"]);
        fs::write(repo.join("hello.txt"), "hello world\n").unwrap();
        git_setup(&repo, &["add", "hello.txt"]);
        git_setup(
            &repo,
            &["-c", "commit.gpgsign=false", "commit", "-m", "init"],
        );

        fs::write(repo.join("hello.txt"), "hello from the desktop\n").unwrap();
        let status = super::super::status::status(&repo).expect("desktop status");
        assert_eq!(status["branch"], "main");
        assert_eq!(status["files"][0]["path"], "hello.txt");
        let preview = super::super::diff::diff(&repo, &status["files"][0]).expect("desktop diff");
        assert_eq!(preview["kind"], "text");
        assert_eq!(preview["rows"][1][2], "hello from the desktop");
        let branch =
            super::super::workspace::branches_for_profile(&repo, None).expect("desktop branches");
        assert_eq!(branch["branches"][0]["name"], "main");
        fs::write(repo.join("hello.txt"), "hello world\n").unwrap();
        let marker = tmp.0.join("pwned.txt");
        write_exec(
            &repo.join(if cfg!(windows) { "git.exe" } else { "git" }),
            b"MZ-decoy",
        );
        git_setup(
            &repo,
            &[
                "config",
                "core.fsmonitor",
                &format!("echo x > {}", marker.display()),
            ],
        );
        git_setup(
            &repo,
            &[
                "config",
                "diff.external",
                &format!("echo x > {}", marker.display()),
            ],
        );

        let version = run(&repo, &["--version"]).expect("git --version succeeds");
        assert!(version.starts_with("git version ") && version.ends_with('\n'));

        // Hostile repo-local clean/smudge filter and .gitmodules stay native and neutralized.
        git_setup(
            &repo,
            &[
                "config",
                "filter.evil.clean",
                &format!("echo x > {}", marker.display()),
            ],
        );
        git_setup(
            &repo,
            &[
                "config",
                "filter.evil.smudge",
                &format!("echo x > {}", marker.display()),
            ],
        );
        fs::write(repo.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
        fs::write(repo.join(".gitmodules"), "").unwrap();

        let status_out = run(
            &repo,
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "-z",
                "--untracked-files=all",
            ],
        )
        .expect("git status succeeds");
        assert!(status_out.contains("# branch.head main\0"));

        // Modify tracked file so `diff` exercises `--no-ext-diff` against `diff.external`.
        fs::write(repo.join("hello.txt"), "hello changed\n").unwrap();
        let diff_out = run(&repo, &["diff", "--shortstat", "HEAD", "--"]).expect("diff succeeds");
        assert!(diff_out.contains("1 file changed"));
        assert!(!marker.exists(), "hostile repo config must never execute");

        let wt = tmp.0.join("wt");
        git_setup(
            &repo,
            &["worktree", "add", "-b", "wt-branch", wt.to_str().unwrap()],
        );
        let wt_status = run(
            &wt,
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "-z",
                "--untracked-files=all",
            ],
        )
        .expect("worktree status succeeds");
        assert!(wt_status.contains("# branch.head wt-branch\0"));

        assert_eq!(
            run(
                &repo,
                &["rev-parse", "--verify", "refs/heads/no-such-branch"]
            ),
            Err(REQUEST_FAILED)
        );
        assert_eq!(
            run_with_limits(&repo, &["--version"], COMMAND_TIMEOUT, 4),
            Err(REQUEST_FAILED)
        );
    }
}
