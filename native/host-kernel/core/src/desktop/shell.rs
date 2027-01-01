//! Native shell launch environment resolver for desktop terminal tabs.
//!
//! Mirrors the shell detection, executable validation, Windows App Execution
//! Alias probing, batch-script invocation, environment filtering, and
//! workspace/folder confinement rules of `src/terminal-host/shell.ts`,
//! `src/terminal-host/projects.ts`, `src/terminal-host/validate.ts`,
//! `src/shared/windows-shell.ts`, and `native/desktop/preview/live-terminal*.ts`.
//! Runs synchronously on a dedicated non-UI worker thread.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

const INVALID_REQUEST: &str = "invalid_request";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const TERMINAL_UNAVAILABLE: &str = "terminal_unavailable";

const MAX_FOLDER_CHARS: usize = 512;
const MAX_SHELL_PATH_CHARS: usize = 4_096;
const MAX_WT_SETTINGS_BYTES: u64 = 2 * 1024 * 1024;
const MAX_GIT_CONFIG_COUNT: u32 = 1_000_000;
const ALIAS_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const ALIAS_PROBE_POLL: Duration = Duration::from_millis(15);
const ALIAS_PROBE_MAX_BYTES: u64 = 4_096;

const APP_VERSION: &str = match option_env!("KETTU_APP_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// Validated shell command, working directory, filtered environment, and display
/// name ready to pass to a local PTY session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub file: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Platform {
    Windows,
    Macos,
    Linux,
}

impl Platform {
    const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else {
            Self::Linux
        }
    }

    const fn is_windows(self) -> bool {
        matches!(self, Self::Windows)
    }
}

struct ShellSpec {
    file: String,
    args: Vec<String>,
    name: String,
    default_env: &'static [(&'static str, &'static str)],
}

const GIT_BASH_ENV: &[(&str, &str)] = &[("CHERE_INVOKING", "1"), ("MSYS2_PATH_TYPE", "inherit")];

/// Resolves a validated manual terminal launch specification for `workspace`
/// (and optional relative `folder`) using projected `settings.get` data.
///
/// Never reads untrusted `cwd` during `PATH` lookup and never leaks credentials
/// or real filesystem paths in errors.
pub fn resolve(
    workspace: &Path,
    settings: &Value,
    folder: Option<&str>,
) -> Result<Launch, &'static str> {
    let raw_env: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    resolve_for_platform_with_probe(
        workspace,
        settings,
        folder,
        Platform::current(),
        &raw_env,
        &probe_windows_app_execution_alias,
    )
}

fn resolve_for_platform_with_probe(
    workspace: &Path,
    settings: &Value,
    folder: Option<&str>,
    platform: Platform,
    raw_env: &[(String, String)],
    probe_alias: &dyn Fn(&Path, &str) -> bool,
) -> Result<Launch, &'static str> {
    let cwd = resolve_workspace_cwd(workspace, folder, platform)?;
    let shell_override = extract_shell_override(settings)?;
    let filtered_env = filter_base_env(raw_env, platform);
    let current_exe = std::env::current_exe()
        .ok()
        .and_then(|p| fs::canonicalize(p).ok());

    let spec = resolve_shell(
        platform,
        &filtered_env,
        shell_override,
        current_exe.as_deref(),
        probe_alias,
    )?;
    if spec.file.is_empty()
        || spec.file.contains('\0')
        || spec.name.is_empty()
        || (platform.is_windows() && (spec.file.contains('"') || spec.file.ends_with('\\')))
    {
        return Err(TERMINAL_UNAVAILABLE);
    }

    let env = build_terminal_env(filtered_env, platform, spec.default_env);
    Ok(Launch {
        file: spec.file,
        args: spec.args,
        cwd,
        env,
        name: spec.name,
    })
}

// ---------------------------------------------------------------------------
// Workspace and relative folder authorization
// ---------------------------------------------------------------------------

fn resolve_workspace_cwd(
    workspace: &Path,
    folder: Option<&str>,
    platform: Platform,
) -> Result<PathBuf, &'static str> {
    let is_windows = platform.is_windows();
    if !is_valid_absolute_root(workspace, is_windows) {
        return Err(OPERATION_RESTRICTED);
    }
    let root_canon = fs::canonicalize(workspace).map_err(|_| OPERATION_RESTRICTED)?;
    let root_meta = fs::symlink_metadata(&root_canon).map_err(|_| OPERATION_RESTRICTED)?;
    if !root_meta.is_dir() || is_symlink_or_reparse(&root_meta) {
        return Err(OPERATION_RESTRICTED);
    }
    let root_key = path_key(&root_canon, is_windows);

    let segments = match folder {
        None => Vec::new(),
        Some(raw) => parse_relative_folder(raw)?,
    };
    if segments.is_empty() {
        return Ok(clean_canonical_cwd(&root_canon, is_windows));
    }

    let mut current = root_canon.clone();
    for seg in &segments {
        current.push(seg);
        let meta = fs::symlink_metadata(&current).map_err(|_| OPERATION_RESTRICTED)?;
        if is_symlink_or_reparse(&meta) {
            // Follow symlink/reparse hops only when every resolved hop stays inside
            // workspace and points to a real non-reparse directory.
            let hop_canon = fs::canonicalize(&current).map_err(|_| OPERATION_RESTRICTED)?;
            let hop_meta = fs::symlink_metadata(&hop_canon).map_err(|_| OPERATION_RESTRICTED)?;
            if !hop_meta.is_dir()
                || is_symlink_or_reparse(&hop_meta)
                || !within_key(&root_key, &path_key(&hop_canon, is_windows), is_windows)
            {
                return Err(OPERATION_RESTRICTED);
            }
        } else if !meta.is_dir() {
            return Err(OPERATION_RESTRICTED);
        }
    }

    let target_canon = fs::canonicalize(&current).map_err(|_| OPERATION_RESTRICTED)?;
    let target_meta = fs::symlink_metadata(&target_canon).map_err(|_| OPERATION_RESTRICTED)?;
    if !target_meta.is_dir()
        || is_symlink_or_reparse(&target_meta)
        || !within_key(&root_key, &path_key(&target_canon, is_windows), is_windows)
    {
        return Err(OPERATION_RESTRICTED);
    }

    Ok(clean_canonical_cwd(&target_canon, is_windows))
}

fn parse_relative_folder(raw: &str) -> Result<Vec<String>, &'static str> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    if utf16_len(raw) > MAX_FOLDER_CHARS
        || raw.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '\u{202A}'..='\u{202E}'
                        | '\u{2066}'..='\u{2069}'
                        | '\u{E0000}'..='\u{E007F}'
                        | '<'
                        | '>'
                        | '"'
                        | '|'
                        | '?'
                        | '*'
                )
        })
    {
        return Err(OPERATION_RESTRICTED);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') || has_windows_drive_prefix(trimmed) {
        return Err(OPERATION_RESTRICTED);
    }
    let mut parts = Vec::new();
    for seg in trimmed.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.contains(':') {
            return Err(OPERATION_RESTRICTED);
        }
        parts.push(seg.to_owned());
    }
    Ok(parts)
}

fn is_valid_absolute_root(path: &Path, is_windows: bool) -> bool {
    let Some(raw) = path.to_str() else {
        return false;
    };
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return false;
    }
    if is_windows {
        if is_windows_device_or_pipe(raw) {
            return false;
        }
        let stripped = strip_windows_verbatim_prefix(raw);
        !is_windows_device_or_pipe(&stripped) && is_windows_drive_or_unc(&stripped)
    } else {
        raw.starts_with('/')
    }
}

fn clean_canonical_cwd(canonical: &Path, is_windows: bool) -> PathBuf {
    if !is_windows {
        return canonical.to_path_buf();
    }
    let Some(raw) = canonical.to_str() else {
        return canonical.to_path_buf();
    };
    let stripped = strip_windows_verbatim_prefix(raw);
    if !stripped.is_empty() && stripped.len() < 248 {
        PathBuf::from(stripped)
    } else {
        canonical.to_path_buf()
    }
}

fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::{FileTypeExt, MetadataExt};
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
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
// Settings extraction
// ---------------------------------------------------------------------------

fn extract_shell_override(settings: &Value) -> Result<Option<&str>, &'static str> {
    let root = settings.as_object().ok_or(INVALID_REQUEST)?;
    if let Some(dev_val) = root.get("developerPaths")
        && !dev_val.is_null()
    {
        let dev = dev_val.as_object().ok_or(INVALID_REQUEST)?;
        if let Some(raw_shell) = dev.get("shellPath") {
            return parse_optional_shell_setting(raw_shell);
        }
    }
    if let Some(term_val) = root.get("terminal")
        && !term_val.is_null()
    {
        let term = term_val.as_object().ok_or(INVALID_REQUEST)?;
        if let Some(raw_shell) = term.get("shellPath") {
            return parse_optional_shell_setting(raw_shell);
        }
    }
    if let Some(raw_shell) = root.get("terminalShellPath") {
        return parse_optional_shell_setting(raw_shell);
    }
    Ok(None)
}

fn parse_optional_shell_setting(val: &Value) -> Result<Option<&str>, &'static str> {
    match val {
        Value::Null => Ok(None),
        Value::String(s)
            if !s.trim().is_empty()
                && utf16_len(s) <= MAX_SHELL_PATH_CHARS
                && !s.chars().any(char::is_control) =>
        {
            Ok(Some(s.as_str()))
        }
        _ => Err(INVALID_REQUEST),
    }
}

// ---------------------------------------------------------------------------
// Shell resolution (Windows and POSIX)
// ---------------------------------------------------------------------------

fn resolve_shell(
    platform: Platform,
    env: &BTreeMap<String, String>,
    override_path: Option<&str>,
    current_exe: Option<&Path>,
    probe_alias: &dyn Fn(&Path, &str) -> bool,
) -> Result<ShellSpec, &'static str> {
    if platform.is_windows() {
        return resolve_windows_shell(env, override_path, current_exe, probe_alias);
    }

    let file = if let Some(raw) = override_path {
        let cleaned = strip_outer_quotes(raw);
        if !is_safe_posix_shell_path(cleaned) {
            return Err(OPERATION_RESTRICTED);
        }
        if !is_runnable_posix_file(Path::new(cleaned), current_exe) {
            return Err(TERMINAL_UNAVAILABLE);
        }
        cleaned
    } else {
        let fallback = if matches!(platform, Platform::Macos) {
            "/bin/zsh"
        } else {
            "/bin/bash"
        };
        let env_shell = read_env(env, "SHELL", platform).filter(|s| {
            is_safe_posix_shell_path(s) && is_runnable_posix_file(Path::new(s), current_exe)
        });
        if let Some(shell) = env_shell {
            shell
        } else if is_runnable_posix_file(Path::new(fallback), current_exe) {
            fallback
        } else if is_runnable_posix_file(Path::new("/bin/sh"), current_exe) {
            "/bin/sh"
        } else {
            return Err(TERMINAL_UNAVAILABLE);
        }
    };

    Ok(ShellSpec {
        file: file.to_owned(),
        args: vec!["-l".to_owned()],
        name: program_name(file, platform),
        default_env: &[],
    })
}

fn resolve_windows_shell(
    env: &BTreeMap<String, String>,
    override_path: Option<&str>,
    current_exe: Option<&Path>,
    probe_alias: &dyn Fn(&Path, &str) -> bool,
) -> Result<ShellSpec, &'static str> {
    if let Some(raw) = override_path {
        return resolve_windows_override(raw, env, current_exe, probe_alias);
    }
    if let Some(git_bash) = resolve_windows_terminal_git_bash(env, current_exe, probe_alias) {
        return Ok(git_bash);
    }
    if let Some(pwsh) = find_windows_pwsh_on_path(env, current_exe, probe_alias) {
        return Ok(windows_plain_spec(pwsh));
    }

    let system_root = windows_system_root(env);
    let ps51 = windows_join(&[
        &system_root,
        "System32",
        "WindowsPowerShell",
        "v1.0",
        "powershell.exe",
    ]);
    if is_runnable_windows_executable(&ps51, current_exe, probe_alias) {
        Ok(windows_plain_spec(ps51))
    } else {
        Err(TERMINAL_UNAVAILABLE)
    }
}

fn windows_system_root(env: &BTreeMap<String, String>) -> String {
    match read_env(env, "SystemRoot", Platform::Windows) {
        Some(raw) if !raw.trim().is_empty() => {
            let norm = normalize_windows_shell_path(raw);
            if is_safe_windows_abs_path(&norm) {
                norm
            } else {
                "C:\\Windows".to_owned()
            }
        }
        _ => "C:\\Windows".to_owned(),
    }
}

fn resolve_windows_cmd_exe(
    env: &BTreeMap<String, String>,
    current_exe: Option<&Path>,
    probe_alias: &dyn Fn(&Path, &str) -> bool,
) -> Option<String> {
    if let Some(comspec) = read_env(env, "ComSpec", Platform::Windows) {
        let norm = normalize_windows_shell_path(comspec);
        if is_safe_windows_abs_path(&norm)
            && windows_ext_lower(&norm) == ".exe"
            && is_runnable_windows_executable(&norm, current_exe, probe_alias)
        {
            return Some(norm);
        }
    }
    let fallback = windows_join(&[&windows_system_root(env), "System32", "cmd.exe"]);
    is_runnable_windows_executable(&fallback, current_exe, probe_alias).then_some(fallback)
}

fn resolve_windows_override(
    raw: &str,
    env: &BTreeMap<String, String>,
    current_exe: Option<&Path>,
    probe_alias: &dyn Fn(&Path, &str) -> bool,
) -> Result<ShellSpec, &'static str> {
    let normalized = normalize_windows_shell_path(raw);
    if normalized.is_empty()
        || normalized.contains('"')
        || normalized.ends_with('\\')
        || has_parent_segment(&normalized)
    {
        return Err(OPERATION_RESTRICTED);
    }

    if is_wsl_bash_path(&normalized) {
        if !is_safe_windows_abs_path(&normalized) {
            return Err(OPERATION_RESTRICTED);
        }
        return if is_runnable_windows_executable(&normalized, current_exe, probe_alias) {
            Ok(windows_plain_spec(normalized))
        } else {
            Err(TERMINAL_UNAVAILABLE)
        };
    }

    if is_windows_git_bash_gui_launcher(&normalized) {
        if !is_safe_windows_abs_path(&normalized) {
            return Err(OPERATION_RESTRICTED);
        }
        let candidates = git_bash_candidates_from_path(&normalized, true);
        let resolved = first_runnable_windows_file(&candidates, current_exe, probe_alias)
            .ok_or(TERMINAL_UNAVAILABLE)?;
        return Ok(windows_bash_spec(resolved));
    }

    if is_windows_bash_path(&normalized) {
        if is_posix_style_shell_path(&normalized) {
            let candidates = windows_git_bash_fallback_candidates(env);
            let resolved = first_runnable_windows_file(&candidates, current_exe, probe_alias)
                .ok_or(TERMINAL_UNAVAILABLE)?;
            return Ok(windows_bash_spec(resolved));
        }
        if !is_safe_windows_abs_path(&normalized) {
            return Err(OPERATION_RESTRICTED);
        }
        return if is_runnable_windows_executable(&normalized, current_exe, probe_alias) {
            Ok(windows_bash_spec(normalized))
        } else {
            Err(TERMINAL_UNAVAILABLE)
        };
    }

    if !is_safe_windows_abs_path(&normalized) {
        return Err(OPERATION_RESTRICTED);
    }

    let ext = windows_ext_lower(&normalized);
    if ext == ".cmd" || ext == ".bat" {
        if normalized
            .chars()
            .any(|c| matches!(c, '&' | '|' | '<' | '>' | '^' | '%' | '!'))
        {
            return Err(OPERATION_RESTRICTED);
        }
        let path = Path::new(&normalized);
        let Ok(meta) = fs::metadata(path) else {
            return Err(TERMINAL_UNAVAILABLE);
        };
        if !meta.is_file() {
            return Err(TERMINAL_UNAVAILABLE);
        }
        if let Ok(canon) = fs::canonicalize(path)
            && is_same_canonical_exe(&canon, current_exe, true)
        {
            return Err(OPERATION_RESTRICTED);
        }
        let cmd_exe =
            resolve_windows_cmd_exe(env, current_exe, probe_alias).ok_or(TERMINAL_UNAVAILABLE)?;
        let name = program_name(&normalized, Platform::Windows);
        return Ok(ShellSpec {
            file: cmd_exe,
            args: vec!["/d".to_owned(), "/c".to_owned(), normalized],
            name,
            default_env: &[],
        });
    }

    if is_runnable_windows_executable(&normalized, current_exe, probe_alias) {
        Ok(windows_plain_spec(normalized))
    } else {
        Err(TERMINAL_UNAVAILABLE)
    }
}

fn windows_plain_spec(file: String) -> ShellSpec {
    let name = program_name(&file, Platform::Windows);
    ShellSpec {
        file,
        args: Vec::new(),
        name,
        default_env: &[],
    }
}

fn windows_bash_spec(file: String) -> ShellSpec {
    let name = program_name(&file, Platform::Windows);
    ShellSpec {
        file,
        args: vec!["--login".to_owned(), "-i".to_owned()],
        name,
        default_env: GIT_BASH_ENV,
    }
}

fn resolve_windows_terminal_git_bash(
    env: &BTreeMap<String, String>,
    current_exe: Option<&Path>,
    probe_alias: &dyn Fn(&Path, &str) -> bool,
) -> Option<ShellSpec> {
    for settings_path in windows_terminal_settings_paths(env) {
        let Some(raw) =
            read_bounded_regular_text_file(Path::new(&settings_path), MAX_WT_SETTINGS_BYTES)
        else {
            continue;
        };
        let Some(profile) = parse_windows_terminal_default_profile(&raw, env) else {
            continue;
        };
        if !profile.is_git_bash {
            return None;
        }
        let mut candidates = Vec::new();
        if let Some(exe) = &profile.executable {
            candidates.extend(git_bash_candidates_from_path(exe, true));
        }
        candidates.extend(windows_git_bash_fallback_candidates(env));
        let candidates = dedupe_windows_paths(candidates);
        if let Some(resolved) = first_runnable_windows_file(&candidates, current_exe, probe_alias) {
            return Some(windows_bash_spec(resolved));
        }
        return None;
    }
    None
}

fn find_windows_pwsh_on_path(
    env: &BTreeMap<String, String>,
    current_exe: Option<&Path>,
    probe_alias: &dyn Fn(&Path, &str) -> bool,
) -> Option<String> {
    let path_val = read_env(env, "PATH", Platform::Windows).unwrap_or("");
    for raw_entry in path_val.split(';') {
        let entry = normalize_windows_shell_path(raw_entry);
        // Reject empty, relative, drive-relative, and root-relative entries so
        // PATH lookup can never resolve against an untrusted cwd.
        if !is_safe_windows_abs_path(&entry) {
            continue;
        }
        let candidate = windows_join(&[&entry, "pwsh.exe"]);
        if is_runnable_windows_executable(&candidate, current_exe, probe_alias) {
            return Some(candidate);
        }
    }
    None
}

fn is_runnable_windows_executable(
    candidate: &str,
    current_exe: Option<&Path>,
    probe_alias: &dyn Fn(&Path, &str) -> bool,
) -> bool {
    if !is_safe_windows_abs_path(candidate) {
        return false;
    }
    let ext = windows_ext_lower(candidate);
    if ext != ".exe" && ext != ".com" {
        return false;
    }

    let path = Path::new(candidate);
    match fs::metadata(path) {
        Ok(meta) => {
            if !meta.is_file() {
                return false;
            }
            if meta.len() == 0 && is_windows_app_execution_alias_path(candidate) {
                return probe_alias(path, shell_basename(candidate));
            }
            match fs::canonicalize(path) {
                Ok(canon) => {
                    if let Some(canon_str) = canon.to_str() {
                        let canon_ext = windows_ext_lower(canon_str);
                        if canon_ext != ".exe" && canon_ext != ".com" {
                            return false;
                        }
                    }
                    if is_same_canonical_exe(&canon, current_exe, true) {
                        return false;
                    }
                }
                Err(_) => {
                    if is_windows_app_execution_alias_path(candidate) {
                        return probe_alias(path, shell_basename(candidate));
                    }
                    if fs::symlink_metadata(path).is_ok_and(|lm| is_symlink_or_reparse(&lm)) {
                        return false;
                    }
                }
            }
            true
        }
        Err(err) => {
            if is_windows_app_execution_alias_path(candidate) && is_windows_alias_stat_error(&err) {
                let Ok(lmeta) = fs::symlink_metadata(path) else {
                    return false;
                };
                if lmeta.is_dir() || !is_symlink_or_reparse(&lmeta) {
                    return false;
                }
                return probe_alias(path, shell_basename(candidate));
            }
            false
        }
    }
}

/// Verifies a Windows App Execution Alias is runnable without opening a
/// Microsoft Store install prompt, mirroring `probeWindowsAppExecutionAlias`
/// in `src/terminal-host/shell.ts`.
fn probe_windows_app_execution_alias(candidate: &Path, program: &str) -> bool {
    if let Ok(target) = fs::read_link(candidate)
        && is_windows_store_redirector(&target)
    {
        return false;
    }

    let mut cmd = Command::new(candidate);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let Ok(mut child) = cmd.spawn() else {
        return false;
    };

    let deadline = Instant::now() + ALIAS_PROBE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                thread::sleep(ALIAS_PROBE_POLL);
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    };

    if !status.success() {
        return false;
    }

    let prog = program_name(program, Platform::Windows).to_ascii_lowercase();
    if prog == "pwsh" || prog == "pwsh-preview" {
        let mut buf = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            let _ = stdout.take(ALIAS_PROBE_MAX_BYTES).read_to_end(&mut buf);
        }
        let text = String::from_utf8_lossy(&buf);
        return text.to_ascii_lowercase().contains("powershell");
    }

    true
}

fn first_runnable_windows_file(
    candidates: &[String],
    current_exe: Option<&Path>,
    probe_alias: &dyn Fn(&Path, &str) -> bool,
) -> Option<String> {
    candidates
        .iter()
        .find(|candidate| is_runnable_windows_executable(candidate, current_exe, probe_alias))
        .cloned()
}

fn is_runnable_posix_file(path: &Path, current_exe: Option<&Path>) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if (meta.permissions().mode() & 0o111) == 0 {
            return false;
        }
    }
    !fs::canonicalize(path)
        .ok()
        .is_some_and(|canon| is_same_canonical_exe(&canon, current_exe, false))
}

fn is_same_canonical_exe(canon: &Path, current_exe: Option<&Path>, is_windows: bool) -> bool {
    current_exe.is_some_and(|cur| path_key(canon, is_windows) == path_key(cur, is_windows))
}

fn read_bounded_regular_text_file(path: &Path, max_bytes: u64) -> Option<String> {
    let lmeta = fs::symlink_metadata(path).ok()?;
    if !lmeta.is_file() || is_symlink_or_reparse(&lmeta) || lmeta.len() > max_bytes {
        return None;
    }
    let file = File::open(path).ok()?;
    let fmeta = file.metadata().ok()?;
    if !fmeta.is_file() || is_symlink_or_reparse(&fmeta) || fmeta.len() > max_bytes {
        return None;
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(max_bytes) as usize);
    file.take(max_bytes + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= max_bytes)
        .then(|| String::from_utf8(bytes).ok())
        .flatten()
}

// ---------------------------------------------------------------------------
// Windows shell and Windows Terminal helpers
// ---------------------------------------------------------------------------

fn strip_outer_quotes(raw: &str) -> &str {
    let trimmed = raw.trim();
    let b = trimmed.as_bytes();
    if b.len() >= 2
        && ((b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\''))
    {
        return trimmed[1..trimmed.len() - 1].trim();
    }
    trimmed
}

fn is_posix_style_shell_path(raw: &str) -> bool {
    let cleaned = strip_outer_quotes(raw);
    cleaned.starts_with('/') && !cleaned.starts_with("//")
}

fn is_safe_posix_shell_path(raw: &str) -> bool {
    !raw.is_empty()
        && raw.starts_with('/')
        && !raw.chars().any(char::is_control)
        && !has_parent_segment(raw)
}

fn is_windows_device_or_pipe(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.starts_with(r"\\.\")
        || lower.starts_with(r"\??\")
        || lower.starts_with(r"\\?\pipe\")
        || lower.starts_with("//./")
        || lower.starts_with("pipe\\")
}

fn has_windows_drive_prefix(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

fn is_windows_drive_or_unc(s: &str) -> bool {
    let b = s.as_bytes();
    let drive =
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    let unc = b.len() >= 3
        && matches!(b[0], b'\\' | b'/')
        && matches!(b[1], b'\\' | b'/')
        && !matches!(b[2], b'\\' | b'/');
    drive || unc
}

fn is_safe_windows_abs_path(s: &str) -> bool {
    !s.is_empty()
        && !s.chars().any(char::is_control)
        && !s.contains('"')
        && !is_windows_device_or_pipe(s)
        && is_windows_drive_or_unc(s)
        && !has_parent_segment(s)
}

fn has_parent_segment(s: &str) -> bool {
    s.split(['/', '\\']).any(|seg| seg == "..")
}

fn collapse_win_slashes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_sep = false;
    for ch in s.chars() {
        if ch == '/' || ch == '\\' {
            if !prev_sep {
                out.push('\\');
                prev_sep = true;
            }
        } else {
            out.push(ch);
            prev_sep = false;
        }
    }
    out
}

fn normalize_windows_shell_path(raw: &str) -> String {
    let cleaned = strip_outer_quotes(raw);
    if cleaned.is_empty() || is_posix_style_shell_path(cleaned) {
        return cleaned.to_owned();
    }
    if let Some(rest) = cleaned
        .strip_prefix("\\\\")
        .or_else(|| cleaned.strip_prefix("//"))
    {
        return format!("\\\\{}", collapse_win_slashes(rest));
    }
    if is_windows_drive_or_unc(cleaned) {
        return format!("{}{}", &cleaned[..2], collapse_win_slashes(&cleaned[2..]));
    }
    cleaned.replace('/', "\\")
}

fn shell_basename(file_path: &str) -> &str {
    let trimmed = strip_outer_quotes(file_path).trim_end_matches(['\\', '/']);
    match trimmed.rfind(['\\', '/']) {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
}

fn windows_dirname(file_path: &str) -> String {
    let norm = normalize_windows_shell_path(file_path);
    let trimmed = norm.trim_end_matches('\\');
    if trimmed.len() == 2 && has_windows_drive_prefix(trimmed) {
        return format!("{trimmed}\\");
    }
    match trimmed.rfind('\\') {
        None => String::new(),
        Some(2) if has_windows_drive_prefix(trimmed) => format!("{}\\", &trimmed[..2]),
        Some(sep) => trimmed[..sep].to_owned(),
    }
}

fn windows_join(parts: &[&str]) -> String {
    let mut iter = parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty());
    let Some(first) = iter.next() else {
        return String::new();
    };
    let mut out = normalize_windows_shell_path(first);
    for part in iter {
        let clean = part.replace('/', "\\");
        let seg = clean.trim_start_matches('\\');
        if !seg.is_empty() {
            if !out.ends_with('\\') {
                out.push('\\');
            }
            out.push_str(seg);
        }
    }
    out
}

fn windows_ext_lower(path: &str) -> String {
    let base = shell_basename(path);
    match base.rfind('.') {
        Some(idx) if idx > 0 => base[idx..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

fn program_name(file: &str, platform: Platform) -> String {
    let base = shell_basename(file);
    if !platform.is_windows() {
        return base.to_owned();
    }
    let lower = base.to_ascii_lowercase();
    for ext in [".exe", ".com", ".cmd", ".bat"] {
        if lower.len() > ext.len() && lower.ends_with(ext) {
            return base[..base.len() - ext.len()].to_owned();
        }
    }
    base.to_owned()
}

fn is_wsl_bash_path(file_path: &str) -> bool {
    let lower = normalize_windows_shell_path(file_path).to_ascii_lowercase();
    ["system32", "sysnative", "syswow64"].iter().any(|dir| {
        ["bash.exe", "bash"].iter().any(|exe| {
            let suffix = format!("windows\\{dir}\\{exe}");
            lower == suffix || lower.ends_with(&format!("\\{suffix}"))
        })
    })
}

fn is_windows_git_bash_gui_launcher(file_path: &str) -> bool {
    matches!(
        shell_basename(file_path).to_ascii_lowercase().as_str(),
        "git-bash.exe" | "git-bash"
    )
}

fn is_bash_like_basename(base_lower: &str) -> bool {
    matches!(
        base_lower,
        "bash.exe" | "bash" | "sh.exe" | "sh" | "zsh.exe" | "zsh"
    )
}

fn is_windows_bash_path(file_path: &str) -> bool {
    let norm = normalize_windows_shell_path(file_path);
    if norm.is_empty() || is_wsl_bash_path(&norm) {
        return false;
    }
    let base = shell_basename(&norm).to_ascii_lowercase();
    base == "git-bash.exe" || base == "git-bash" || is_bash_like_basename(&base)
}

fn dedupe_windows_paths(paths: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for candidate in paths {
        let norm = normalize_windows_shell_path(&candidate);
        if !norm.is_empty() && seen.insert(norm.to_ascii_lowercase()) {
            out.push(norm);
        }
    }
    out
}

fn git_bash_candidates_from_path(raw_path: &str, prefer_bin_wrapper: bool) -> Vec<String> {
    let norm = normalize_windows_shell_path(raw_path);
    if norm.is_empty() || is_posix_style_shell_path(&norm) || is_wsl_bash_path(&norm) {
        return Vec::new();
    }
    let base = shell_basename(&norm).to_ascii_lowercase();
    if base == "git-bash.exe" || base == "git-bash" {
        let root = windows_dirname(&norm);
        return if root.is_empty() {
            Vec::new()
        } else {
            dedupe_windows_paths([
                windows_join(&[&root, "bin", "bash.exe"]),
                windows_join(&[&root, "usr", "bin", "bash.exe"]),
            ])
        };
    }
    if base == "git.exe" || base == "git" {
        let parent = windows_dirname(&norm);
        if parent.is_empty() {
            return Vec::new();
        }
        let pbase = shell_basename(&parent).to_ascii_lowercase();
        let root = if pbase == "cmd" || pbase == "bin" {
            let grand = windows_dirname(&parent);
            let gbase = shell_basename(&grand).to_ascii_lowercase();
            if pbase == "bin"
                && matches!(gbase.as_str(), "usr" | "mingw64" | "mingw32" | "clangarm64")
            {
                windows_dirname(&grand)
            } else {
                grand
            }
        } else {
            parent.clone()
        };
        return if root.is_empty() {
            Vec::new()
        } else {
            dedupe_windows_paths([
                windows_join(&[&root, "bin", "bash.exe"]),
                windows_join(&[&root, "usr", "bin", "bash.exe"]),
                windows_join(&[&parent, "bash.exe"]),
            ])
        };
    }
    if is_bash_like_basename(&base) {
        let parent = windows_dirname(&norm);
        let pbase = shell_basename(&parent).to_ascii_lowercase();
        let grand = if parent.is_empty() {
            String::new()
        } else {
            windows_dirname(&parent)
        };
        if pbase == "bin" && shell_basename(&grand).eq_ignore_ascii_case("usr") {
            let root = windows_dirname(&grand);
            if !root.is_empty() {
                let wrapper = windows_join(&[&root, "bin", "bash.exe"]);
                return dedupe_windows_paths(if prefer_bin_wrapper {
                    [wrapper, norm]
                } else {
                    [norm, wrapper]
                });
            }
        }
        if pbase == "bin" && !grand.is_empty() {
            return dedupe_windows_paths([norm, windows_join(&[&grand, "usr", "bin", "bash.exe"])]);
        }
        return vec![norm];
    }
    Vec::new()
}

fn windows_git_bash_fallback_candidates(env: &BTreeMap<String, String>) -> Vec<String> {
    let mut candidates = Vec::new();
    for raw_entry in read_env(env, "PATH", Platform::Windows)
        .unwrap_or("")
        .split(';')
    {
        let entry = normalize_windows_shell_path(raw_entry);
        if !is_safe_windows_abs_path(&entry) {
            continue;
        }
        let lower = entry.to_ascii_lowercase();
        if lower.contains("git") || lower.contains("msys") || lower.contains("cygwin") {
            candidates.extend(git_bash_candidates_from_path(
                &windows_join(&[&entry, "git.exe"]),
                false,
            ));
            candidates.push(windows_join(&[&entry, "bash.exe"]));
        }
    }

    let drive = read_env(env, "SystemDrive", Platform::Windows)
        .map(|s| s.trim().trim_end_matches('\\'))
        .filter(|s| s.len() == 2 && has_windows_drive_prefix(s))
        .unwrap_or("C:");
    let mut roots = Vec::new();
    for (var, sub) in [
        ("ProgramFiles", &["Git"][..]),
        ("ProgramFiles(x86)", &["Git"][..]),
        ("LOCALAPPDATA", &["Programs", "Git"][..]),
        ("SCOOP", &["apps", "git", "current"][..]),
        ("USERPROFILE", &["scoop", "apps", "git", "current"][..]),
    ] {
        if let Some(val) = read_env(env, var, Platform::Windows) {
            let norm = normalize_windows_shell_path(val);
            if is_safe_windows_abs_path(&norm) {
                let mut parts = Vec::with_capacity(1 + sub.len());
                parts.push(norm.as_str());
                parts.extend_from_slice(sub);
                roots.push(windows_join(&parts));
            }
        }
    }
    roots.push(windows_join(&[&format!("{drive}\\"), "Git"]));
    for root in roots {
        candidates.push(windows_join(&[&root, "bin", "bash.exe"]));
        candidates.push(windows_join(&[&root, "usr", "bin", "bash.exe"]));
    }
    dedupe_windows_paths(candidates)
}

fn is_windows_app_execution_alias_path(candidate: &str) -> bool {
    if windows_ext_lower(candidate) != ".exe" {
        return false;
    }
    let dir = windows_dirname(candidate);
    let segs: Vec<&str> = dir.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
    segs.last()
        .is_some_and(|s| s.eq_ignore_ascii_case("windowsapps"))
        || (segs.len() >= 2 && segs[segs.len() - 2].eq_ignore_ascii_case("windowsapps"))
}

fn is_windows_store_redirector(target: &Path) -> bool {
    let Some(raw) = target.to_str() else {
        return false;
    };
    let base = shell_basename(raw).to_ascii_lowercase();
    base.starts_with("appinstaller") && base.ends_with("redirector.exe")
}

fn is_windows_alias_stat_error(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::PermissionDenied
            | io::ErrorKind::InvalidInput
            | io::ErrorKind::Unsupported
            | io::ErrorKind::IsADirectory
    ) {
        return true;
    }
    #[cfg(windows)]
    if let Some(code) = err.raw_os_error() {
        // Includes Win32 1920 (ERROR_CANT_ACCESS_FILE) for IO_REPARSE_TAG_APPEXECLINK.
        return matches!(
            code as u32,
            1 | 5 | 50 | 87 | 1920 | 1921 | 4390 | 4392 | 4393
        );
    }
    false
}

fn windows_terminal_settings_paths(env: &BTreeMap<String, String>) -> Vec<String> {
    let Some(raw) = read_env(env, "LOCALAPPDATA", Platform::Windows) else {
        return Vec::new();
    };
    let clean = normalize_windows_shell_path(raw);
    if !is_safe_windows_abs_path(&clean) {
        return Vec::new();
    }
    vec![
        windows_join(&[
            &clean,
            "Packages",
            "Microsoft.WindowsTerminal_8wekyb3d8bbwe",
            "LocalState",
            "settings.json",
        ]),
        windows_join(&[
            &clean,
            "Packages",
            "Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe",
            "LocalState",
            "settings.json",
        ]),
        windows_join(&[&clean, "Microsoft", "Windows Terminal", "settings.json"]),
    ]
}

struct WindowsTerminalDefaultProfile {
    executable: Option<String>,
    is_git_bash: bool,
}

fn parse_windows_terminal_default_profile(
    raw_json: &str,
    env: &BTreeMap<String, String>,
) -> Option<WindowsTerminalDefaultProfile> {
    let clean = strip_jsonc(raw_json.strip_prefix('\u{feff}').unwrap_or(raw_json));
    let parsed: Value = serde_json::from_str(&clean).ok()?;
    let root = parsed.as_object()?;
    let default_profile = root.get("defaultProfile")?.as_str()?.trim();
    if default_profile.is_empty() {
        return None;
    }

    let list = match root.get("profiles")? {
        Value::Array(arr) => arr.as_slice(),
        Value::Object(obj) => obj.get("list")?.as_array()?.as_slice(),
        _ => return None,
    };
    let target = default_profile.to_ascii_lowercase();
    let entry = list.iter().find_map(|item| {
        let rec = item.as_object()?;
        let matches_field = |k: &str| {
            rec.get(k)
                .and_then(Value::as_str)
                .is_some_and(|s| s.trim().eq_ignore_ascii_case(&target))
        };
        (matches_field("guid") || matches_field("name")).then_some(rec)
    })?;

    let profile_name = entry
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let source = entry
        .get("source")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let commandline = entry
        .get("commandline")
        .and_then(Value::as_str)
        .unwrap_or("");
    let executable = (!commandline.is_empty())
        .then(|| extract_windows_command_executable(commandline, env))
        .flatten();
    let is_git_bash = executable.as_deref().is_some_and(is_windows_bash_path)
        || source.eq_ignore_ascii_case("git.bash")
        || profile_name.is_some_and(contains_git_bash_words);

    Some(WindowsTerminalDefaultProfile {
        executable,
        is_git_bash,
    })
}

fn contains_git_bash_words(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let b = lower.as_bytes();
    for i in 0..b.len().saturating_sub(2) {
        if &b[i..i + 3] == b"git" && (i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
            let mut j = i + 3;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j + 4 <= b.len()
                && &b[j..j + 4] == b"bash"
                && (j + 4 == b.len() || !b[j + 4].is_ascii_alphanumeric())
            {
                return true;
            }
        }
    }
    false
}

fn expand_windows_env_vars(value: &str, env: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push('%');
            out.push_str(after);
            return out;
        };
        let var = &after[..end];
        if var.is_empty() {
            out.push_str("%%");
        } else if let Some(val) = read_env(env, var, Platform::Windows) {
            out.push_str(val);
        } else {
            out.push('%');
            out.push_str(var);
            out.push('%');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn extract_windows_command_executable(
    commandline: &str,
    env: &BTreeMap<String, String>,
) -> Option<String> {
    let trimmed = commandline.trim();
    if trimmed.is_empty() {
        return None;
    }
    for quote in ['"', '\''] {
        if let Some(rest) = trimmed.strip_prefix(quote) {
            let close = rest.find(quote)?;
            if close == 0 {
                return None;
            }
            let norm = normalize_windows_shell_path(&expand_windows_env_vars(&rest[..close], env));
            return (!norm.is_empty()).then_some(norm);
        }
    }

    let expanded = expand_windows_env_vars(trimmed, env);
    let expanded = expanded.trim();
    if expanded.is_empty() {
        return None;
    }
    let lower = expanded.to_ascii_lowercase();
    let mut best_end: Option<usize> = None;
    for ext in [".exe", ".com", ".cmd", ".bat"] {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(ext) {
            let end = from + pos + ext.len();
            if end == expanded.len() || expanded[end..].starts_with(char::is_whitespace) {
                best_end = Some(best_end.map_or(end, |prev| prev.min(end)));
                break;
            }
            from = end;
        }
    }
    let token = best_end.map_or_else(
        || expanded.split_whitespace().next().unwrap_or(""),
        |end| &expanded[..end],
    );
    let norm = normalize_windows_shell_path(token);
    (!norm.is_empty()).then_some(norm)
}

fn strip_jsonc(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut no_comments = String::with_capacity(raw.len());
    let (mut in_str, mut escaped, mut i) = (false, false, 0);
    while i < bytes.len() {
        if in_str {
            let ch = raw[i..].chars().next().unwrap();
            no_comments.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            i += ch.len_utf8();
        } else if bytes[i] == b'"' {
            in_str = true;
            no_comments.push('"');
            i += 1;
        } else if bytes[i..].starts_with(b"//") {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i..].starts_with(b"/*") {
            i += 2;
            while i + 1 < bytes.len() && !bytes[i..].starts_with(b"*/") {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            let ch = raw[i..].chars().next().unwrap();
            no_comments.push(ch);
            i += ch.len_utf8();
        }
    }

    let nc = no_comments.as_bytes();
    let mut out = String::with_capacity(no_comments.len());
    let (mut in_str, mut escaped, mut idx) = (false, false, 0);
    while idx < nc.len() {
        if in_str {
            let ch = no_comments[idx..].chars().next().unwrap();
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            idx += ch.len_utf8();
        } else if nc[idx] == b'"' {
            in_str = true;
            out.push('"');
            idx += 1;
        } else if nc[idx] == b',' {
            let mut look = idx + 1;
            while look < nc.len() && nc[look].is_ascii_whitespace() {
                look += 1;
            }
            if look < nc.len() && matches!(nc[look], b'}' | b']') {
                idx += 1;
            } else {
                out.push(',');
                idx += 1;
            }
        } else {
            let ch = no_comments[idx..].chars().next().unwrap();
            out.push(ch);
            idx += ch.len_utf8();
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Environment filtering and terminal variable construction
// ---------------------------------------------------------------------------

fn filter_base_env(raw_env: &[(String, String)], platform: Platform) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let mut seen_upper: HashMap<String, String> = HashMap::new();
    for (key, value) in raw_env {
        if key.is_empty() || key.contains(['\0', '=']) || value.contains('\0') {
            continue;
        }
        if is_private_or_secret_env_key(key) || contains_secret_value(value) {
            continue;
        }
        if platform.is_windows() {
            let upper = key.to_ascii_uppercase();
            if let Some(prev_key) = seen_upper.insert(upper, key.clone()) {
                env.remove(&prev_key);
            }
        }
        env.insert(key.clone(), value.clone());
    }
    env
}

fn build_terminal_env(
    mut env: BTreeMap<String, String>,
    platform: Platform,
    shell_defaults: &[(&'static str, &'static str)],
) -> BTreeMap<String, String> {
    set_env(&mut env, "TERM", "xterm-256color", platform);
    set_env(&mut env, "COLORTERM", "truecolor", platform);
    set_env(&mut env, "TERM_PROGRAM", "Kettu", platform);
    set_env(&mut env, "TERM_PROGRAM_VERSION", APP_VERSION, platform);
    if matches!(platform, Platform::Macos)
        && read_env(&env, "LANG", platform).is_none_or(str::is_empty)
    {
        set_env(&mut env, "LANG", "en_US.UTF-8", platform);
    }
    if platform.is_windows() {
        let index = read_env(&env, "GIT_CONFIG_COUNT", Platform::Windows)
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|&n| n <= MAX_GIT_CONFIG_COUNT)
            .unwrap_or(0);
        set_env(
            &mut env,
            "GIT_CONFIG_COUNT",
            &(index + 1).to_string(),
            Platform::Windows,
        );
        set_env(
            &mut env,
            &format!("GIT_CONFIG_KEY_{index}"),
            "core.longpaths",
            Platform::Windows,
        );
        set_env(
            &mut env,
            &format!("GIT_CONFIG_VALUE_{index}"),
            "true",
            Platform::Windows,
        );
    }
    for &(key, value) in shell_defaults {
        if read_env(&env, key, platform).is_none() {
            set_env(&mut env, key, value, platform);
        }
    }
    env
}

fn read_env<'a>(
    env: &'a BTreeMap<String, String>,
    key: &str,
    platform: Platform,
) -> Option<&'a str> {
    if !platform.is_windows() {
        return env.get(key).map(String::as_str);
    }
    env.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

fn set_env(env: &mut BTreeMap<String, String>, key: &str, value: &str, platform: Platform) {
    if platform.is_windows() {
        let stale: Vec<String> = env
            .keys()
            .filter(|k| k.eq_ignore_ascii_case(key))
            .cloned()
            .collect();
        for old in stale {
            env.remove(&old);
        }
    }
    env.insert(key.to_owned(), value.to_owned());
}

fn is_private_or_secret_env_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.starts_with("kettu_")
        || lower.starts_with("oinas_")
        || lower.starts_with("electron_")
        || lower.contains("secret")
        || lower.contains("token")
        || lower.contains("password")
        || lower.contains("passwd")
        || lower.contains("credential")
        || lower.contains("authorization")
        || contains_key_pair(&lower, "api", "key")
        || contains_key_pair(&lower, "private", "key")
        || contains_key_pair(&lower, "access", "key")
}

fn contains_key_pair(lower: &str, head: &str, tail: &str) -> bool {
    let b = lower.as_bytes();
    let (hb, tb) = (head.as_bytes(), tail.as_bytes());
    let mut pos = 0;
    while pos + hb.len() + tb.len() <= b.len() {
        let Some(rel) = lower[pos..].find(head) else {
            break;
        };
        let after = pos + rel + hb.len();
        if b[after..].starts_with(tb)
            || (after < b.len()
                && matches!(b[after], b'_' | b'-')
                && b[after + 1..].starts_with(tb))
        {
            return true;
        }
        pos = after;
    }
    false
}

/// Detects common secret shapes in inherited environment values, mirroring
/// `redactTerminalText(value) !== value` in `native/desktop/preview/live-terminal.ts`.
fn contains_secret_value(value: &str) -> bool {
    (value.contains("-----BEGIN ") && value.contains("PRIVATE KEY-----"))
        || has_bearer_or_basic_token(value)
        || has_prefixed_token(value, "sk-", 16, |b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
        })
        || ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"]
            .iter()
            .any(|p| has_prefixed_token(value, p, 20, |b| b.is_ascii_alphanumeric()))
        || has_prefixed_token(value, "github_pat_", 20, |b| {
            b.is_ascii_alphanumeric() || b == b'_'
        })
        || has_aws_access_key(value)
        || has_jwt(value)
        || has_url_password(value)
        || has_inline_secret_assignment(value)
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn has_bearer_or_basic_token(value: &str) -> bool {
    let b = value.as_bytes();
    for scheme in ["Bearer", "Basic"] {
        let mut from = 0;
        while let Some(rel) = value[from..].find(scheme) {
            let start = from + rel;
            let after = start + scheme.len();
            if (start == 0 || !is_word_byte(b[start - 1]))
                && after < b.len()
                && b[after].is_ascii_whitespace()
            {
                let mut i = after;
                while i < b.len() && b[i].is_ascii_whitespace() {
                    i += 1;
                }
                let tok_start = i;
                while i < b.len()
                    && (b[i].is_ascii_alphanumeric()
                        || matches!(b[i], b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-'))
                {
                    i += 1;
                }
                if i - tok_start >= 8 {
                    return true;
                }
            }
            from = after;
        }
    }
    false
}

fn has_prefixed_token(
    value: &str,
    prefix: &str,
    min_tail: usize,
    valid: impl Fn(u8) -> bool,
) -> bool {
    let b = value.as_bytes();
    let mut from = 0;
    while let Some(rel) = value[from..].find(prefix) {
        let start = from + rel;
        let after = start + prefix.len();
        if start == 0 || !is_word_byte(b[start - 1]) {
            let mut i = after;
            while i < b.len() && valid(b[i]) {
                i += 1;
            }
            if i - after >= min_tail {
                return true;
            }
        }
        from = after;
    }
    false
}

fn has_aws_access_key(value: &str) -> bool {
    let b = value.as_bytes();
    for prefix in ["AKIA", "ASIA"] {
        let mut from = 0;
        while let Some(rel) = value[from..].find(prefix) {
            let start = from + rel;
            let end = start + 20;
            if (start == 0 || !is_word_byte(b[start - 1]))
                && end <= b.len()
                && (end == b.len() || !is_word_byte(b[end]))
                && b[start + 4..end]
                    .iter()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            {
                return true;
            }
            from = start + 4;
        }
    }
    false
}

fn has_jwt(value: &str) -> bool {
    if !value.contains(".eyJ") {
        return false;
    }
    let b = value.as_bytes();
    let is_b64 = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-');
    let mut from = 0;
    while let Some(rel) = value[from..].find("eyJ") {
        let start = from + rel;
        if start == 0 || !is_word_byte(b[start - 1]) {
            let mut i = start + 3;
            while i < b.len() && is_b64(b[i]) {
                i += 1;
            }
            if i - (start + 3) >= 8 && b[i..].starts_with(b".eyJ") {
                let mut j = i + 4;
                while j < b.len() && is_b64(b[j]) {
                    j += 1;
                }
                if j - (i + 4) >= 8 && j < b.len() && b[j] == b'.' {
                    let mut k = j + 1;
                    while k < b.len() && is_b64(b[k]) {
                        k += 1;
                    }
                    if k - (j + 1) >= 8 {
                        return true;
                    }
                }
            }
        }
        from = start + 3;
    }
    false
}

fn has_url_password(value: &str) -> bool {
    let b = value.as_bytes();
    let mut from = 0;
    while let Some(rel) = value[from..].find("://") {
        let sep = from + rel;
        if sep > 0 {
            let mut s = sep;
            while s > 0
                && (b[s - 1].is_ascii_alphanumeric() || matches!(b[s - 1], b'+' | b'.' | b'-'))
            {
                s -= 1;
            }
            let len = sep - s;
            if (1..=32).contains(&len)
                && b[s].is_ascii_alphabetic()
                && (s == 0 || !is_word_byte(b[s - 1]))
            {
                let mut end = sep + 3;
                while end < b.len()
                    && !b[end].is_ascii_whitespace()
                    && !matches!(b[end], b'/' | b'?' | b'#' | b'"' | b'\'')
                {
                    end += 1;
                }
                if let Some(at) = value[sep + 3..end].find('@')
                    && let Some(colon) = value[sep + 3..sep + 3 + at].find(':')
                    && colon > 0
                    && colon + 1 < at
                {
                    return true;
                }
            }
        }
        from = sep + 3;
    }
    false
}

fn has_inline_secret_assignment(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let b = lower.as_bytes();
    for kw in [
        "authorization",
        "set-cookie",
        "cookie",
        "api_key",
        "api-key",
        "apikey",
        "secret",
        "token",
        "password",
        "passwd",
        "private_key",
        "access_key",
    ] {
        let mut from = 0;
        while let Some(rel) = lower[from..].find(kw) {
            let start = from + rel;
            let mut i = start + kw.len();
            if start > 0 && is_word_byte(b[start - 1]) {
                from = i;
                continue;
            }
            while i < b.len() && matches!(b[i], b'"' | b'\'' | b' ' | b'\t') {
                i += 1;
            }
            if i < b.len() && matches!(b[i], b':' | b'=') {
                i += 1;
                while i < b.len() && matches!(b[i], b' ' | b'\t' | b'"' | b'\'') {
                    i += 1;
                }
                let val_start = i;
                while i < b.len()
                    && !matches!(
                        b[i],
                        b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b';' | b'}' | b']'
                    )
                {
                    i += 1;
                }
                let tok = &lower[val_start..i];
                if !tok.is_empty()
                    && !matches!(
                        tok,
                        "true" | "false" | "null" | "undefined" | "none" | "<redacted>"
                    )
                    && !tok
                        .bytes()
                        .all(|c| c.is_ascii_digit() || c == b'.' || c == b'*')
                {
                    return true;
                }
            }
            from = start + kw.len();
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Path key normalization
// ---------------------------------------------------------------------------

fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        text.encode_utf16().count()
    }
}

fn strip_windows_verbatim_prefix(value: &str) -> String {
    let b = value.as_bytes();
    if b.len() >= 8 && &b[..4] == b"\\\\?\\" && b[4..8].eq_ignore_ascii_case(b"UNC\\") {
        return format!("\\\\{}", &value[8..]);
    }
    value.strip_prefix("\\\\?\\").unwrap_or(value).to_owned()
}

fn path_key_str(value: &str, is_windows: bool) -> String {
    if is_windows {
        let stripped = strip_windows_verbatim_prefix(value).replace('/', "\\");
        let trimmed = stripped.trim_end_matches('\\');
        if trimmed.len() == 2 && has_windows_drive_prefix(trimmed) {
            format!("{}\\", trimmed.to_lowercase())
        } else {
            trimmed.to_lowercase()
        }
    } else if value.len() > 1 {
        value.trim_end_matches('/').to_owned()
    } else {
        value.to_owned()
    }
}

fn path_key(path: &Path, is_windows: bool) -> String {
    path_key_str(&path.to_string_lossy(), is_windows)
}

fn within_key(outer: &str, inner: &str, is_windows: bool) -> bool {
    if inner == outer {
        return true;
    }
    let sep = if is_windows { b'\\' } else { b'/' };
    if outer.as_bytes().last() == Some(&sep) {
        inner.starts_with(outer)
    } else {
        inner.len() > outer.len()
            && inner.starts_with(outer)
            && inner.as_bytes()[outer.len()] == sep
    }
}

// ---------------------------------------------------------------------------
// Focused unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kettu-desktop-shell-test-{}-{}-{id}",
                std::process::id(),
                label
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp test dir");
            Self { path: dir }
        }

        fn mkdir(&self, rel: &str) -> PathBuf {
            let p = self.path.join(rel);
            fs::create_dir_all(&p).expect("create test subdir");
            p
        }

        fn write_exec(&self, rel: &str, bytes: &[u8]) -> PathBuf {
            let p = self.path.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(&p, bytes).expect("write test file");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut perms = fs::metadata(&p).expect("metadata").permissions();
                perms.set_mode(0o755);
                fs::set_permissions(&p, perms).expect("chmod +x");
            }
            p
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn default_projected_settings() -> Value {
        serde_json::from_str(include_str!("settings_defaults.json"))
            .expect("valid settings_defaults.json")
    }

    fn resolve_for_platform(
        workspace: &Path,
        settings: &Value,
        folder: Option<&str>,
        platform: Platform,
        raw_env: &[(String, String)],
    ) -> Result<Launch, &'static str> {
        resolve_for_platform_with_probe(workspace, settings, folder, platform, raw_env, &|_, _| {
            false
        })
    }

    #[test]
    fn filters_private_host_and_secret_environment_variables() {
        let raw = vec![
            ("PATH".to_owned(), r"C:\Windows\System32".to_owned()),
            ("USERPROFILE".to_owned(), r"C:\Users\dev".to_owned()),
            ("KETTU_GPUI_DATA_DIR".to_owned(), r"C:\profile".to_owned()),
            ("kettu_user_data".to_owned(), r"C:\profile".to_owned()),
            ("OINAS_INTERNAL".to_owned(), "1".to_owned()),
            ("ELECTRON_RUN_AS_NODE".to_owned(), "1".to_owned()),
            ("OPENAI_API_KEY".to_owned(), "plain".to_owned()),
            ("MY_SECRET_VAL".to_owned(), "plain".to_owned()),
            ("GITHUB_TOKEN".to_owned(), "plain".to_owned()),
            ("DB_PASSWORD".to_owned(), "plain".to_owned()),
            ("AWS_ACCESS_KEY_ID".to_owned(), "plain".to_owned()),
            ("SSH_PRIVATE_KEY".to_owned(), "plain".to_owned()),
            ("HTTP_AUTHORIZATION".to_owned(), "plain".to_owned()),
            (
                "INNOCUOUS_SK".to_owned(),
                "sk-1234567890abcdef1234".to_owned(),
            ),
            (
                "INNOCUOUS_GH".to_owned(),
                "ghp_123456789012345678901234567890".to_owned(),
            ),
            (
                "INNOCUOUS_AWS".to_owned(),
                "AKIAIOSFODNN7EXAMPLE".to_owned(),
            ),
            (
                "INNOCUOUS_BEARER".to_owned(),
                "Bearer abcdef1234567890".to_owned(),
            ),
            (
                "INNOCUOUS_PEM".to_owned(),
                "-----BEGIN RSA PRIVATE KEY-----\nMIIE".to_owned(),
            ),
            (
                "INNOCUOUS_INLINE".to_owned(),
                "Authorization: CustomOpaqueSecret".to_owned(),
            ),
            (
                "HTTP_PROXY".to_owned(),
                "http://alice:hunter2@127.0.0.1:7890".to_owned(),
            ),
            ("HTTPS_PROXY".to_owned(), "http://127.0.0.1:7890".to_owned()),
            ("GIT_CONFIG_COUNT".to_owned(), "1".to_owned()),
            ("GIT_CONFIG_KEY_0".to_owned(), "user.name".to_owned()),
            ("GIT_CONFIG_VALUE_0".to_owned(), "Dev".to_owned()),
            ("=C:".to_owned(), r"C:\work".to_owned()),
            ("BAD\0KEY".to_owned(), "1".to_owned()),
            ("BAD_VAL".to_owned(), "a\0b".to_owned()),
        ];

        let filtered = filter_base_env(&raw, Platform::Windows);
        assert!(filtered.contains_key("PATH"));
        assert!(filtered.contains_key("USERPROFILE"));
        assert!(filtered.contains_key("HTTPS_PROXY"));
        assert!(filtered.contains_key("GIT_CONFIG_KEY_0"));

        for blocked in [
            "KETTU_GPUI_DATA_DIR",
            "kettu_user_data",
            "OINAS_INTERNAL",
            "ELECTRON_RUN_AS_NODE",
            "OPENAI_API_KEY",
            "MY_SECRET_VAL",
            "GITHUB_TOKEN",
            "DB_PASSWORD",
            "AWS_ACCESS_KEY_ID",
            "SSH_PRIVATE_KEY",
            "HTTP_AUTHORIZATION",
            "INNOCUOUS_SK",
            "INNOCUOUS_GH",
            "INNOCUOUS_AWS",
            "INNOCUOUS_BEARER",
            "INNOCUOUS_PEM",
            "INNOCUOUS_INLINE",
            "HTTP_PROXY",
            "=C:",
            "BAD\0KEY",
            "BAD_VAL",
        ] {
            assert!(
                !filtered.contains_key(blocked),
                "expected {blocked} to be filtered"
            );
        }

        let final_env = build_terminal_env(filtered, Platform::Windows, GIT_BASH_ENV);
        assert_eq!(
            final_env.get("TERM").map(String::as_str),
            Some("xterm-256color")
        );
        assert_eq!(
            final_env.get("COLORTERM").map(String::as_str),
            Some("truecolor")
        );
        assert_eq!(
            final_env.get("TERM_PROGRAM").map(String::as_str),
            Some("Kettu")
        );
        assert_eq!(
            final_env.get("GIT_CONFIG_COUNT").map(String::as_str),
            Some("2")
        );
        assert_eq!(
            final_env.get("GIT_CONFIG_KEY_1").map(String::as_str),
            Some("core.longpaths")
        );
        assert_eq!(
            final_env.get("GIT_CONFIG_VALUE_1").map(String::as_str),
            Some("true")
        );
        assert_eq!(
            final_env.get("CHERE_INVOKING").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            final_env.get("MSYS2_PATH_TYPE").map(String::as_str),
            Some("inherit")
        );
    }

    #[test]
    fn validates_relative_folders_and_rejects_escapes() {
        assert_eq!(parse_relative_folder(""), Ok(Vec::new()));
        assert_eq!(parse_relative_folder("   "), Ok(Vec::new()));
        assert_eq!(parse_relative_folder("."), Ok(Vec::new()));
        assert_eq!(parse_relative_folder("./"), Ok(Vec::new()));
        assert_eq!(
            parse_relative_folder(r"packages\api\sub\"),
            Ok(vec!["packages".into(), "api".into(), "sub".into()])
        );
        assert_eq!(
            parse_relative_folder("./packages//./api/"),
            Ok(vec!["packages".into(), "api".into()])
        );

        let overlong = "a".repeat(MAX_FOLDER_CHARS + 1);
        for bad in [
            "/etc",
            r"\Windows",
            r"\\server\share",
            r"C:\Repo\sub",
            "c:sub",
            "../outside",
            "packages/../../outside",
            r"packages\..\outside",
            "packages/\0bad",
            "packages/\u{E0001}tag",
            "packages/sub:stream",
            "packages/bad*name",
            overlong.as_str(),
        ] {
            assert_eq!(
                parse_relative_folder(bad),
                Err(OPERATION_RESTRICTED),
                "expected invalid folder to be restricted: {bad:?}"
            );
        }
    }

    #[test]
    fn parses_windows_terminal_jsonc_git_bash_profile_and_alias_paths() {
        let env = BTreeMap::from([("ProgramFiles".to_owned(), r"C:\Program Files".to_owned())]);
        let wt_jsonc = r#"{
            // Default profile set to Git Bash
            "defaultProfile": "{2ece5bfe-50ed-5f3a-ab87-5cd4baafed2b}",
            "profiles": {
                "list": [
                    {
                        "guid": "{2ece5bfe-50ed-5f3a-ab87-5cd4baafed2b}",
                        "name": "Git Bash",
                        "commandline": "\"%PROGRAMFILES%\\Git\\bin\\bash.exe\" -i -l",
                    },
                ],
            },
        }"#;
        let profile = parse_windows_terminal_default_profile(wt_jsonc, &env).expect("parsed wt");
        assert!(profile.is_git_bash);
        assert_eq!(
            profile.executable.as_deref(),
            Some(r"C:\Program Files\Git\bin\bash.exe")
        );

        assert!(is_windows_app_execution_alias_path(
            r"C:\Users\alice\AppData\Local\Microsoft\WindowsApps\pwsh.exe"
        ));
        assert!(is_windows_app_execution_alias_path(
            r"C:\Users\alice\AppData\Local\Microsoft\WindowsApps\Microsoft.PowerShell_8wekyb3d8bbwe\pwsh.exe"
        ));
        assert!(!is_windows_app_execution_alias_path(
            r"C:\Program Files\PowerShell\7\pwsh.exe"
        ));
        assert!(!is_windows_app_execution_alias_path(
            r"C:\Users\alice\AppData\Local\Microsoft\WindowsApps\pwsh.bat"
        ));
        assert!(is_windows_store_redirector(Path::new(
            r"C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller\AppInstallerPythonRedirector.exe"
        )));
    }

    #[test]
    fn enforces_settings_shapes_and_folder_restrictions_on_disk() {
        let tmp = TempDir::new("folder");
        let ws = tmp.mkdir("ws");
        let sub = tmp.mkdir("ws/packages/api");
        let _file = tmp.write_exec("ws/not-a-dir", b"hi");

        assert_eq!(
            resolve_for_platform(
                &ws,
                &json!(null),
                Some("../outside"),
                Platform::current(),
                &[]
            ),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            resolve_for_platform(
                &ws,
                &default_projected_settings(),
                Some("not-a-dir"),
                Platform::current(),
                &[]
            ),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            resolve_for_platform(
                &ws,
                &default_projected_settings(),
                Some("missing-dir"),
                Platform::current(),
                &[]
            ),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            resolve_for_platform(
                Path::new("relative/workspace"),
                &default_projected_settings(),
                None,
                Platform::current(),
                &[]
            ),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            resolve_for_platform(&ws, &json!("bad"), None, Platform::current(), &[]),
            Err(INVALID_REQUEST)
        );

        let resolved_sub = resolve_workspace_cwd(&ws, Some("packages/api"), Platform::current())
            .expect("valid relative subfolder");
        let expected_sub = clean_canonical_cwd(&fs::canonicalize(&sub).unwrap(), cfg!(windows));
        assert_eq!(resolved_sub, expected_sub);
    }

    #[test]
    fn blocks_escaping_symlink_or_reparse_folder() {
        let tmp = TempDir::new("reparse");
        let ws = tmp.mkdir("ws");
        let outside = tmp.mkdir("outside");
        let escape_link = ws.join("escape");

        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, &escape_link).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&outside, &escape_link).is_ok();
        #[cfg(not(any(unix, windows)))]
        let linked = false;

        if linked {
            assert_eq!(
                resolve_workspace_cwd(&ws, Some("escape"), Platform::current()),
                Err(OPERATION_RESTRICTED)
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_detection_honors_override_pwsh_powershell_wt_batch_and_alias_probes() {
        let tmp = TempDir::new("win");
        let ws = tmp.mkdir("ws");
        let sub = tmp.mkdir("ws/sub");
        // Decoy pwsh.exe inside workspace must never be picked via relative PATH.
        let _decoy = tmp.write_exec("ws/pwsh.exe", b"MZ");
        let pwsh_dir = tmp.mkdir("pwsh7");
        let pwsh = tmp.write_exec("pwsh7/pwsh.exe", b"MZ");
        let sysroot = tmp.mkdir("Windows");
        let cmd_exe = tmp.write_exec("Windows/System32/cmd.exe", b"MZ");
        let ps51 = tmp.write_exec(
            "Windows/System32/WindowsPowerShell/v1.0/powershell.exe",
            b"MZ",
        );
        let wsl_bash = tmp.write_exec("Windows/System32/bash.exe", b"MZ");
        let git_bash = tmp.write_exec("Git/bin/bash.exe", b"MZ");
        let git_gui = tmp.write_exec("Git/git-bash.exe", b"MZ");
        let custom_nu = tmp.write_exec("tools/nu.exe", b"MZ");
        let custom_cmd = tmp.write_exec("tools/shell.cmd", b"@echo off\r\n");

        // 1. Default prefers pwsh.exe on absolute PATH over PowerShell 5.1.
        let env_pwsh = vec![
            (
                "Path".to_owned(),
                format!(".;relative\\bin;{}", pwsh_dir.to_string_lossy()),
            ),
            (
                "SystemRoot".to_owned(),
                sysroot.to_string_lossy().into_owned(),
            ),
        ];
        let launch = resolve_for_platform(
            &ws,
            &default_projected_settings(),
            Some("sub"),
            Platform::Windows,
            &env_pwsh,
        )
        .expect("pwsh on PATH");
        assert_eq!(
            launch.file,
            normalize_windows_shell_path(&pwsh.to_string_lossy())
        );
        assert_eq!(launch.name, "pwsh");
        assert!(launch.args.is_empty());
        assert_eq!(
            launch.cwd,
            clean_canonical_cwd(&fs::canonicalize(&sub).unwrap(), true)
        );

        // 2. Falls back to Windows PowerShell 5.1 when pwsh.exe is absent from absolute PATH.
        let env_ps51 = vec![
            ("PATH".to_owned(), ".;.\\ws;".to_owned()),
            (
                "SystemRoot".to_owned(),
                sysroot.to_string_lossy().into_owned(),
            ),
        ];
        let fallback = resolve_for_platform(
            &ws,
            &default_projected_settings(),
            None,
            Platform::Windows,
            &env_ps51,
        )
        .expect("powershell 5.1 fallback");
        assert_eq!(
            fallback.file,
            normalize_windows_shell_path(&ps51.to_string_lossy())
        );
        assert_eq!(fallback.name, "powershell");

        // 3. Explicit user shellPath override wins over PATH detection.
        let custom_settings = json!({
            "terminal": { "fontSize": 13, "shellPath": custom_nu.to_string_lossy() }
        });
        let custom =
            resolve_for_platform(&ws, &custom_settings, None, Platform::Windows, &env_pwsh)
                .expect("custom nu.exe");
        assert_eq!(
            custom.file,
            normalize_windows_shell_path(&custom_nu.to_string_lossy())
        );
        assert_eq!(custom.name, "nu");

        // 4. git-bash.exe GUI launcher rewrites to console bin\bash.exe with MSYS2 defaults.
        let gui_settings = json!({
            "developerPaths": { "shellPath": git_gui.to_string_lossy(), "worktreeRoot": null }
        });
        let bash = resolve_for_platform(&ws, &gui_settings, None, Platform::Windows, &env_pwsh)
            .expect("git-bash GUI rewrite");
        assert_eq!(
            bash.file,
            normalize_windows_shell_path(&git_bash.to_string_lossy())
        );
        assert_eq!(bash.args, vec!["--login", "-i"]);
        assert_eq!(bash.name, "bash");
        assert_eq!(
            bash.env.get("CHERE_INVOKING").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            bash.env.get("MSYS2_PATH_TYPE").map(String::as_str),
            Some("inherit")
        );

        // 5. Legacy WSL System32\bash.exe stays free of --login flags and MSYS2 env vars.
        let wsl_settings = json!({
            "terminal": { "shellPath": wsl_bash.to_string_lossy() }
        });
        let wsl = resolve_for_platform(&ws, &wsl_settings, None, Platform::Windows, &env_pwsh)
            .expect("wsl bash");
        assert!(wsl.args.is_empty());
        assert!(!wsl.env.contains_key("CHERE_INVOKING"));

        // 6. Windows Terminal default Git Bash profile resolves without override.
        let local_app = tmp.mkdir("LocalAppData");
        let wt_json = json!({
            "defaultProfile": "{git}",
            "profiles": {
                "list": [{
                    "guid": "{git}",
                    "name": "Git Bash",
                    "commandline": format!("\"{}\" -i -l", git_bash.to_string_lossy())
                }]
            }
        });
        let _wt = tmp.write_exec(
            "LocalAppData/Packages/Microsoft.WindowsTerminal_8wekyb3d8bbwe/LocalState/settings.json",
            wt_json.to_string().as_bytes(),
        );
        let env_wt = vec![
            (
                "LOCALAPPDATA".to_owned(),
                local_app.to_string_lossy().into_owned(),
            ),
            (
                "SystemRoot".to_owned(),
                sysroot.to_string_lossy().into_owned(),
            ),
        ];
        let wt_launch = resolve_for_platform(
            &ws,
            &default_projected_settings(),
            None,
            Platform::Windows,
            &env_wt,
        )
        .expect("wt git bash");
        assert_eq!(
            wt_launch.file,
            normalize_windows_shell_path(&git_bash.to_string_lossy())
        );
        assert_eq!(wt_launch.args, vec!["--login", "-i"]);

        // 7. Batch script override launches cleanly via cmd.exe /d /c.
        let cmd_settings = json!({ "terminal": { "shellPath": custom_cmd.to_string_lossy() } });
        let batch_launch =
            resolve_for_platform(&ws, &cmd_settings, None, Platform::Windows, &env_pwsh)
                .expect("batch script via cmd.exe");
        assert_eq!(
            batch_launch.file,
            normalize_windows_shell_path(&cmd_exe.to_string_lossy())
        );
        assert_eq!(
            batch_launch.args,
            vec![
                "/d".to_owned(),
                "/c".to_owned(),
                normalize_windows_shell_path(&custom_cmd.to_string_lossy())
            ]
        );
        assert_eq!(batch_launch.name, "shell");

        // 8. 0-byte WindowsApps alias skips unusable stub (falling back to PowerShell 5.1)
        //    and selects the alias when the probe confirms it is runnable.
        let apps_dir = tmp.mkdir("Local/Microsoft/WindowsApps");
        let alias = tmp.write_exec("Local/Microsoft/WindowsApps/pwsh.exe", b"");
        let env_alias = vec![
            ("PATH".to_owned(), apps_dir.to_string_lossy().into_owned()),
            (
                "SystemRoot".to_owned(),
                sysroot.to_string_lossy().into_owned(),
            ),
        ];
        let skipped_alias = resolve_for_platform_with_probe(
            &ws,
            &default_projected_settings(),
            None,
            Platform::Windows,
            &env_alias,
            &|_, _| false,
        )
        .expect("fallback to ps51 when alias fails probe");
        assert_eq!(
            skipped_alias.file,
            normalize_windows_shell_path(&ps51.to_string_lossy())
        );

        let accepted_alias = resolve_for_platform_with_probe(
            &ws,
            &default_projected_settings(),
            None,
            Platform::Windows,
            &env_alias,
            &|_, _| true,
        )
        .expect("accept verified WindowsApps alias");
        assert_eq!(
            accepted_alias.file,
            normalize_windows_shell_path(&alias.to_string_lossy())
        );
        assert_eq!(accepted_alias.name, "pwsh");

        // 9. Missing override returns terminal_unavailable; unsafe override returns operation_restricted.
        let missing_settings = json!({
            "terminal": { "shellPath": tmp.path.join("tools/missing.exe").to_string_lossy() }
        });
        assert_eq!(
            resolve_for_platform(&ws, &missing_settings, None, Platform::Windows, &env_pwsh),
            Err(TERMINAL_UNAVAILABLE)
        );
        let unsafe_settings = json!({ "terminal": { "shellPath": r"C:\tools\..\pwsh.exe" } });
        assert_eq!(
            resolve_for_platform(&ws, &unsafe_settings, None, Platform::Windows, &env_pwsh),
            Err(OPERATION_RESTRICTED)
        );
    }

    #[cfg(unix)]
    #[test]
    fn posix_detection_honors_override_shell_env_and_macos_lang() {
        let tmp = TempDir::new("posix");
        let ws = tmp.mkdir("ws");
        let fish = tmp.write_exec("bin/fish", b"#!/bin/sh\n");
        let custom = tmp.write_exec("bin/zsh", b"#!/bin/sh\n");
        let non_exec = tmp.path.join("bin/plain");
        fs::write(&non_exec, b"#!/bin/sh\n").unwrap();
        let raw_env = vec![
            ("SHELL".to_owned(), fish.to_string_lossy().into_owned()),
            ("KETTU_SECRET_PATH".to_owned(), "/tmp/secret".to_owned()),
        ];

        let launch = resolve_for_platform(
            &ws,
            &default_projected_settings(),
            None,
            Platform::Macos,
            &raw_env,
        )
        .expect("posix SHELL env");
        assert_eq!(launch.file, fish.to_string_lossy());
        assert_eq!(launch.args, vec!["-l"]);
        assert_eq!(launch.name, "fish");
        assert_eq!(
            launch.env.get("LANG").map(String::as_str),
            Some("en_US.UTF-8")
        );
        assert!(!launch.env.contains_key("KETTU_SECRET_PATH"));

        let override_settings = json!({ "terminal": { "shellPath": custom.to_string_lossy() } });
        let custom_launch =
            resolve_for_platform(&ws, &override_settings, None, Platform::Linux, &raw_env)
                .expect("posix override");
        assert_eq!(custom_launch.file, custom.to_string_lossy());
        assert_eq!(custom_launch.name, "zsh");
        assert!(!custom_launch.env.contains_key("LANG"));

        let bad_override = json!({ "terminal": { "shellPath": non_exec.to_string_lossy() } });
        assert_eq!(
            resolve_for_platform(&ws, &bad_override, None, Platform::Linux, &raw_env),
            Err(TERMINAL_UNAVAILABLE)
        );
        let escape_override = json!({ "terminal": { "shellPath": "/bin/../sh" } });
        assert_eq!(
            resolve_for_platform(&ws, &escape_override, None, Platform::Linux, &raw_env),
            Err(OPERATION_RESTRICTED)
        );
    }
}
