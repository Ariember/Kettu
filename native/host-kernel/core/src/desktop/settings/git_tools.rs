//! Local `settings.gitTools` handler matching `projectGitTools` in
//! `native/desktop/preview/live-developer-tools.ts` and `probeToolsDetailed` in
//! `src/agent-host/git/gh.ts`.
//!
//! Runs only fixed read-only version and GitHub CLI auth-status probes from
//! sanitized `PATH` executables with bounded output and timeouts. Custom
//! network proxies are applied to `gh` probes without exposing credentials.

use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::desktop::account::vault::SecretBytes;

use super::proxy::resolve_network_proxy_env;

const GIT_TIMEOUT: Duration = Duration::from_secs(10);
const GH_TIMEOUT: Duration = Duration::from_secs(10);
const AUTH_TOKEN_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const READ_CHUNK_BYTES: usize = 8 * 1024;

const REMOVED_ENV: &[&str] = &[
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
    "GH_REPO",
    "GH_DEBUG",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GhState {
    NotInstalled,
    SignedOut,
    Ready,
}

impl GhState {
    fn wire(self) -> &'static str {
        match self {
            Self::NotInstalled => "not-installed",
            Self::SignedOut => "signed-out",
            Self::Ready => "ready",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProbedTools {
    pub(super) git_found: bool,
    pub(super) git_version: Option<String>,
    pub(super) gh_state: GhState,
    pub(super) gh_version: Option<String>,
    pub(super) gh_account: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AuthClass {
    Ready {
        account: Option<String>,
    },
    SignedOut,
    Transient {
        account: Option<String>,
        has_credentials: bool,
    },
}

enum ResolveOutcome {
    Found(PathBuf),
    NotFound,
}

struct ProbeOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

pub(super) fn handle_git_tools(
    raw: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 1 {
        return Err("unexpected_field");
    }
    let proxy_env = resolve_network_proxy_env(raw)?;

    let path_env = std::env::var_os("PATH")
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_default();
    let pathext_env = std::env::var_os("PATHEXT").map(|v| v.to_string_lossy().into_owned());

    let git_path = match resolve_tool_exe("git", &path_env, pathext_env.as_deref(), cfg!(windows)) {
        ResolveOutcome::Found(p) => Some(p),
        ResolveOutcome::NotFound => None,
    };
    let gh_path = match resolve_tool_exe("gh", &path_env, pathext_env.as_deref(), cfg!(windows)) {
        ResolveOutcome::Found(p) => Some(p),
        ResolveOutcome::NotFound => None,
    };

    let proxy_ref = proxy_env.as_ref();
    let probed = thread::scope(|scope| {
        let git_handle = scope.spawn(|| probe_git(git_path.as_deref()));
        let gh_handle = scope.spawn(|| probe_gh(gh_path.as_deref(), proxy_ref));
        let (git_found, git_version) = git_handle.join().unwrap_or((false, None));
        let (gh_state, gh_version, gh_account) =
            gh_handle
                .join()
                .unwrap_or((GhState::NotInstalled, None, None));
        ProbedTools {
            git_found,
            git_version,
            gh_state,
            gh_version,
            gh_account,
        }
    });

    Ok((project_git_tools(&probed), None))
}

fn probe_git(exe: Option<&Path>) -> (bool, Option<String>) {
    let Some(exe) = exe else {
        return (false, None);
    };
    let Some(out) = run_tool(exe, &["--version"], GIT_TIMEOUT, true, None) else {
        return (true, None);
    };
    let version = if !out.timed_out && out.code == Some(0) {
        parse_git_version(&out.stdout)
    } else {
        None
    };
    (true, version)
}

fn probe_gh(
    exe: Option<&Path>,
    proxy: Option<&(SecretBytes, String)>,
) -> (GhState, Option<String>, Option<String>) {
    let Some(exe) = exe else {
        return (GhState::NotInstalled, None, None);
    };
    let version = run_tool(exe, &["--version"], GH_TIMEOUT, true, None)
        .filter(|out| !out.timed_out && out.code == Some(0))
        .and_then(|out| parse_gh_version(&out.stdout));

    let Some(mut auth) = run_tool(
        exe,
        &[
            "auth",
            "status",
            "--hostname",
            "github.com",
            "--json",
            "hosts",
        ],
        GH_TIMEOUT,
        true,
        proxy,
    ) else {
        return (GhState::Ready, version, None);
    };

    if !auth.timed_out
        && auth.code != Some(0)
        && contains_ascii_ci(&auth.stderr, "unknown flag:")
        && auth.stderr.contains("--json")
        && let Some(fallback) = run_tool(
            exe,
            &["auth", "status", "--hostname", "github.com"],
            GH_TIMEOUT,
            true,
            proxy,
        )
    {
        auth = fallback;
    }

    match classify_gh_auth_status(&auth.stdout, &auth.stderr, auth.code, auth.timed_out) {
        AuthClass::Ready { account } => (GhState::Ready, version, account),
        AuthClass::SignedOut => (GhState::SignedOut, version, None),
        AuthClass::Transient {
            account,
            has_credentials,
        } => {
            // Mirror `probeToolsDetailed`: when a cold probe hits a timeout or
            // network error with no local account metadata, check offline token
            // presence. Discard stdout so no token bytes are ever read on exit 0.
            if !has_credentials
                && account.is_none()
                && let Some(tok) = run_tool(
                    exe,
                    &["auth", "token", "--hostname", "github.com", "--no-refresh"],
                    AUTH_TOKEN_TIMEOUT,
                    false,
                    proxy,
                )
                && !tok.timed_out
                && tok.code != Some(0)
                && is_missing_local_token(&tok.stderr)
            {
                return (GhState::SignedOut, version, None);
            }
            (GhState::Ready, version, account)
        }
    }
}

pub(super) fn project_git_tools(tools: &ProbedTools) -> Value {
    let git_version = tools
        .git_found
        .then_some(tools.git_version.as_deref())
        .flatten()
        .filter(|v| is_valid_cli_version(v))
        .map(str::to_owned);
    let gh_version = (tools.gh_state == GhState::Ready)
        .then_some(tools.gh_version.as_deref())
        .flatten()
        .filter(|v| is_valid_cli_version(v))
        .map(str::to_owned);
    let gh_account = (tools.gh_state == GhState::Ready)
        .then_some(tools.gh_account.as_deref())
        .flatten()
        .filter(|a| is_valid_gh_account(a))
        .map(str::to_owned);

    json!({
        "gitFound": tools.git_found,
        "gitVersion": git_version,
        "ghState": tools.gh_state.wire(),
        "ghVersion": gh_version,
        "ghAccount": gh_account,
    })
}

fn is_valid_cli_version(v: &str) -> bool {
    let bytes = v.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_digit()
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'))
}

fn is_valid_gh_account(a: &str) -> bool {
    let bytes = a.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 39
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'-')
}

pub(super) fn parse_git_version(output: &str) -> Option<String> {
    let rest = output.split_once("git version ")?.1;
    let tok = rest.split_whitespace().next()?;
    (!tok.is_empty()).then(|| tok.to_owned())
}

pub(super) fn parse_gh_version(output: &str) -> Option<String> {
    let rest = output.split_once("gh version ")?.1;
    let tok = rest.split_whitespace().next()?;
    (!tok.is_empty()).then(|| tok.to_owned())
}

pub(super) fn classify_gh_auth_status(
    stdout: &str,
    stderr: &str,
    code: Option<i32>,
    timed_out: bool,
) -> AuthClass {
    if timed_out {
        return AuthClass::Transient {
            account: None,
            has_credentials: false,
        };
    }
    if let Some(from_json) = classify_gh_auth_json(stdout) {
        return from_json;
    }

    let combined = format!("{stdout}\n{stderr}");
    if code == Some(0) {
        return AuthClass::Ready {
            account: parse_gh_account(&combined),
        };
    }
    let (ready, account) = parse_plain_text_gh_accounts(&combined);
    if ready {
        return AuthClass::Ready { account };
    }
    if is_transient_gh_network_error(&combined) {
        return AuthClass::Transient {
            has_credentials: account.is_some(),
            account,
        };
    }
    if is_genuine_gh_auth_failure(&combined) {
        return AuthClass::SignedOut;
    }
    AuthClass::Transient {
        has_credentials: account.is_some(),
        account,
    }
}

fn classify_gh_auth_json(stdout: &str) -> Option<AuthClass> {
    let trimmed = stdout.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let parsed: Value = serde_json::from_str(trimmed).ok()?;
    let hosts = parsed.as_object()?.get("hosts")?.as_object()?;
    let host_entry = hosts
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("github.com"))
        .map(|(_, v)| v);
    let Some(entries_arr) = host_entry.and_then(Value::as_array) else {
        return Some(AuthClass::SignedOut);
    };
    let entries: Vec<&Map<String, Value>> =
        entries_arr.iter().filter_map(Value::as_object).collect();
    if entries.is_empty() {
        return Some(AuthClass::SignedOut);
    }

    let active = entries
        .iter()
        .copied()
        .find(|e| e.get("active") == Some(&Value::Bool(true)))
        .unwrap_or(entries[0]);
    let login = active
        .get("login")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let token_source = active
        .get("tokenSource")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let has_credentials = login.is_some() || token_source.is_some();

    match active.get("state").and_then(Value::as_str) {
        Some("success") => Some(AuthClass::Ready { account: login }),
        Some("error") => {
            let err_text = active.get("error").and_then(Value::as_str).unwrap_or("");
            if is_transient_gh_network_error(err_text) {
                Some(AuthClass::Transient {
                    account: login,
                    has_credentials,
                })
            } else if is_genuine_gh_auth_failure(err_text) {
                Some(AuthClass::SignedOut)
            } else {
                Some(AuthClass::Transient {
                    account: login,
                    has_credentials,
                })
            }
        }
        _ => Some(AuthClass::Transient {
            account: login,
            has_credentials,
        }),
    }
}

fn parse_gh_account(output: &str) -> Option<String> {
    let mut accounts: Vec<(String, bool)> = Vec::new();
    for line in output.lines() {
        if let Some((_, rest)) = line.split_once("Logged in to ") {
            let mut tokens = rest.split_whitespace();
            let _host = tokens.next();
            let kind = tokens.next();
            let login = tokens.next();
            if matches!(kind, Some("account" | "as"))
                && let Some(name) = login
                && !name.is_empty()
            {
                accounts.push((name.to_owned(), false));
                continue;
            }
        }
        if line.contains("Active account: true")
            && let Some(last) = accounts.last_mut()
        {
            last.1 = true;
        }
    }
    accounts
        .iter()
        .find(|(_, active)| *active)
        .or_else(|| accounts.first())
        .map(|(name, _)| name.clone())
}

fn parse_plain_text_gh_accounts(output: &str) -> (bool, Option<String>) {
    let mut accounts: Vec<(bool, Option<String>, bool)> = Vec::new();
    for line in output.lines() {
        if let Some((ready, rest)) = line
            .split_once("Logged in to ")
            .map(|(_, r)| (true, r))
            .or_else(|| {
                line.split_once("Failed to log in to ")
                    .map(|(_, r)| (false, r))
            })
        {
            let mut tokens = rest.split_whitespace();
            let _host = tokens.next();
            let kind = tokens.next();
            let name = match kind {
                Some("account" | "as") => tokens.next().map(str::to_owned),
                Some("using") if tokens.next() == Some("token") => None,
                _ => continue,
            };
            accounts.push((ready, name, false));
            continue;
        }
        if line.contains("Active account: true")
            && let Some(last) = accounts.last_mut()
        {
            last.2 = true;
        }
    }
    if let Some((ready, name, _)) = accounts.iter().find(|(_, _, active)| *active) {
        return (*ready, name.clone());
    }
    if let Some((ready, name, _)) = accounts.iter().find(|(ready, _, _)| *ready) {
        return (*ready, name.clone());
    }
    match accounts.first() {
        Some((ready, name, _)) => (*ready, name.clone()),
        None => (false, None),
    }
}

fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

fn is_missing_local_token(text: &str) -> bool {
    contains_ascii_ci(text, "no oauth token found")
        || contains_ascii_ci(text, "not logged in")
        || contains_ascii_ci(text, "gh auth login")
}

fn is_transient_gh_network_error(text: &str) -> bool {
    const PATTERNS: &[&str] = &[
        "unexpected eof",
        "connection reset",
        "connection refused",
        "broken pipe",
        "timed out",
        "i/o timeout",
        "tls handshake timeout",
        "context deadline exceeded",
        "client.timeout",
        "no such host",
        "temporary failure in name resolution",
        "network is unreachable",
        "host is unreachable",
        "no route to host",
        "dial tcp",
        "proxyconnect",
        "error connecting to",
        "econnreset",
        "econnrefused",
        "etimedout",
        "enotfound",
        "eai_again",
        "ehostunreach",
        "enetunreach",
        "internal server error",
        "bad gateway",
        "service unavailable",
        "gateway timeout",
        "too many requests",
        "http 429",
        "status code: 429",
        "http 500",
        "http 502",
        "http 503",
        "http 504",
        "status code: 500",
        "status code: 502",
        "status code: 503",
        "status code: 504",
    ];
    if PATTERNS.iter().any(|p| contains_ascii_ci(text, p)) {
        return true;
    }
    // Whole-word `EOF`.
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok.eq_ignore_ascii_case("eof"))
}

fn is_genuine_gh_auth_failure(text: &str) -> bool {
    const PATTERNS: &[&str] = &[
        "not logged in",
        "you are not logged in",
        "gh auth login",
        "no oauth token",
        "populate the gh_token",
        "failed to find host",
        "http 401",
        "401 unauthorized",
        "status code: 401",
        "bad credentials",
        "requires authentication",
        "authentication failed",
        "not authenticated",
    ];
    if PATTERNS.iter().any(|p| contains_ascii_ci(text, p)) {
        return true;
    }
    for line in text.lines() {
        for sentence in line.split('.') {
            let lower = sentence.to_ascii_lowercase();
            if let Some(pos) = lower.find("token") {
                let after = &lower[pos + "token".len()..];
                if after
                    .as_bytes()
                    .first()
                    .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_')
                    && ["invalid", "expired", "revoked", "missing", "not found"]
                        .iter()
                        .any(|kw| after.contains(kw))
                {
                    return true;
                }
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Safe PATH executable resolution & bounded execution
// ---------------------------------------------------------------------------

fn resolve_tool_exe(
    tool: &str,
    path_env: &str,
    pathext_env: Option<&str>,
    is_windows: bool,
) -> ResolveOutcome {
    let dirs = parse_safe_path_dirs(path_env, is_windows);
    if is_windows {
        let exts = windows_pathext_entries(pathext_env);
        let mut shim_fallback: Option<PathBuf> = None;
        for dir in &dirs {
            for ext in &exts {
                let candidate = Path::new(dir).join(format!("{tool}{ext}"));
                let Ok(meta) = fs::metadata(&candidate) else {
                    continue;
                };
                if !meta.is_file() || meta.len() == 0 {
                    continue;
                }
                let Ok(canon) = fs::canonicalize(&candidate) else {
                    continue;
                };
                if is_windows_native_exe(&canon) {
                    return ResolveOutcome::Found(candidate);
                }
                if shim_fallback.is_none() && is_safe_windows_batch_shim(&candidate) {
                    shim_fallback = Some(candidate);
                }
            }
        }
        match shim_fallback {
            Some(path) => ResolveOutcome::Found(path),
            None => ResolveOutcome::NotFound,
        }
    } else {
        for dir in &dirs {
            let candidate = Path::new(dir).join(tool);
            if is_unix_executable(&candidate) {
                return ResolveOutcome::Found(candidate);
            }
        }
        ResolveOutcome::NotFound
    }
}

fn windows_pathext_entries(pathext: Option<&str>) -> Vec<String> {
    let raw = pathext
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(".COM;.EXE;.BAT;.CMD");
    let mut out = Vec::new();
    for item in raw.split(';') {
        let ext = item.trim();
        if ext.len() >= 2
            && ext.starts_with('.')
            && ext[1..].bytes().all(|b| b.is_ascii_alphanumeric())
        {
            let lower = ext.to_ascii_lowercase();
            if !out.contains(&lower) {
                out.push(lower);
            }
        }
    }
    if out.is_empty() {
        out.push(".exe".to_owned());
        out.push(".com".to_owned());
    }
    out
}

fn is_windows_native_exe(canon: &Path) -> bool {
    let Some(s) = canon.to_str() else {
        return false;
    };
    let base = s
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("");
    match base.rfind('.') {
        Some(pos) if pos > 0 => {
            base[pos..].eq_ignore_ascii_case(".exe") || base[pos..].eq_ignore_ascii_case(".com")
        }
        _ => false,
    }
}

fn is_unix_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn is_windows_drive_abs(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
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

fn is_safe_windows_batch_shim(path: &Path) -> bool {
    let Some(s) = path.to_str() else {
        return false;
    };
    let lower = s.to_ascii_lowercase();
    (lower.ends_with(".cmd") || lower.ends_with(".bat"))
        && !s
            .chars()
            .any(|c| c.is_control() || matches!(c, '&' | '|' | '<' | '>' | '^' | '%' | '!' | '"'))
}

fn run_tool(
    exe: &Path,
    args: &[&str],
    timeout: Duration,
    capture_stdout: bool,
    proxy: Option<&(SecretBytes, String)>,
) -> Option<ProbeOutput> {
    let safe_cwd = exe
        .parent()
        .filter(|d| fs::metadata(d).is_ok_and(|m| m.is_dir()))?;
    let mut cmd = if cfg!(windows) && is_safe_windows_batch_shim(exe) {
        let comspec = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
        let mut c = Command::new(comspec);
        c.arg("/d").arg("/c").arg(exe).args(args);
        c
    } else {
        let mut c = Command::new(exe);
        c.args(args);
        c
    };
    cmd.current_dir(safe_cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(if capture_stdout {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::piped());
    for key in REMOVED_ENV {
        cmd.env_remove(key);
    }
    if let Some((proxy_url, no_proxy)) = proxy
        && let Ok(url_str) = proxy_url.as_str()
    {
        for key in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            cmd.env(key, url_str);
        }
        if no_proxy.is_empty() {
            cmd.env_remove("NO_PROXY").env_remove("no_proxy");
        } else {
            cmd.env("NO_PROXY", no_proxy).env("no_proxy", no_proxy);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.env("NoDefaultCurrentDirectoryInExePath", "1")
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }

    let mut guard = ChildGuard::spawn(&mut cmd)?;
    let stdout_rx = guard.child.stdout.take().map(spawn_bounded_reader);
    let stderr_rx = guard.child.stderr.take().map(spawn_bounded_reader);

    let deadline = Instant::now() + timeout;
    let Some(status) = guard.wait_until(deadline) else {
        guard.terminate_and_reap();
        return Some(ProbeOutput {
            code: None,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: true,
        });
    };

    let stdout_bytes = stdout_rx
        .and_then(|rx| rx.recv_timeout(Duration::from_millis(500)).ok())
        .unwrap_or_default();
    let stderr_bytes = stderr_rx
        .and_then(|rx| rx.recv_timeout(Duration::from_millis(500)).ok())
        .unwrap_or_default();

    Some(ProbeOutput {
        code: status.code(),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        timed_out: false,
    })
}

fn spawn_bounded_reader(mut reader: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut out = Vec::new();
        let mut chunk = [0u8; READ_CHUNK_BYTES];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let room = MAX_OUTPUT_BYTES.saturating_sub(out.len());
                    if room > 0 {
                        out.extend_from_slice(&chunk[..n.min(room)]);
                    }
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = tx.send(out);
    });
    rx
}

struct ChildGuard {
    child: Child,
    #[cfg(windows)]
    job: Option<crate::pty::windows_job::WindowsJobGroup>,
    cached_status: Option<ExitStatus>,
    reaped: bool,
}

impl ChildGuard {
    fn spawn(cmd: &mut Command) -> Option<Self> {
        let mut child = cmd.spawn().ok()?;
        let (mut cached_status, mut reaped) = (None, false);
        #[cfg(windows)]
        let job = {
            use std::os::windows::io::AsRawHandle;
            let Ok(job) = crate::pty::windows_job::WindowsJobGroup::create() else {
                let _ = child.kill();
                let _ = child.wait();
                return None;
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
                        return None;
                    }
                },
            }
        };
        Some(Self {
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
        // SAFETY: `child` owns a live process handle for this call.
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
