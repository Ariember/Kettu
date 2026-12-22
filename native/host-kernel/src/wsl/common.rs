//! Shared WSL command construction, validation, output decoding, problem
//! classification, and child-process tree cleanup helpers.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use crate::js_text::utf16_len;
use crate::process_status::os_error_code;
use tokio::process::{Child, Command};

const MAX_WSL_DISTRO_UTF16: usize = 255;
const MAX_WSL_ARGS: usize = 1024;
pub(crate) const DEFAULT_MAX_OUTPUT_BYTES: usize = 256 * 1024;
pub(crate) const MAX_OUTPUT_BYTES_LIMIT: usize = 4 * 1024 * 1024;
pub(crate) const KILL_REAP_GRACE: Duration = Duration::from_millis(1_000);

const INTERNAL_DISTROS: &[&str] = &[
    "docker-desktop",
    "docker-desktop-data",
    "rancher-desktop",
    "rancher-desktop-data",
];

pub(crate) fn is_internal_wsl_distro_inner(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    INTERNAL_DISTROS.contains(&lower.as_str())
}

pub(crate) fn parse_wsl_distro_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    if name.is_empty() || utf16_len(name) > MAX_WSL_DISTRO_UTF16 || name.starts_with('-') {
        return None;
    }
    if raw
        .chars()
        .any(|ch| matches!(ch as u32, 0x00..=0x1f | 0x7f))
    {
        return None;
    }
    Some(name.to_string())
}

pub(crate) fn normalize_wsl_text(raw: &str) -> String {
    let stripped = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let mut out = String::with_capacity(stripped.len());
    let mut chars = stripped.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\0' => {}
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                out.push('\n');
            }
            other => out.push(other),
        }
    }
    out
}

pub(crate) fn decode_wsl_output_bytes(data: &[u8]) -> String {
    if data.is_empty() {
        return String::new();
    }
    let has_utf16_le_bom = data.len() >= 2 && data[0] == 0xff && data[1] == 0xfe;
    let has_nul = data.contains(&0);
    if has_utf16_le_bom || has_nul {
        decode_utf16le_bytes(data)
    } else {
        let decoded = String::from_utf8_lossy(data);
        normalize_wsl_text(&decoded)
    }
}

fn decode_utf16le_bytes(data: &[u8]) -> String {
    let mut units = Vec::with_capacity(data.len() / 2);
    for pair in data.as_chunks::<2>().0 {
        units.push(u16::from_le_bytes(*pair));
    }
    let decoded = String::from_utf16_lossy(&units);
    normalize_wsl_text(&decoded)
}

/// Bounded tail byte buffer that preserves UTF-16LE 2-byte alignment and UTF-8
/// code-point boundaries when older bytes are evicted from the front.
pub(crate) struct WslTailBuffer {
    bytes: VecDeque<u8>,
    limit: usize,
    dropped_bytes: usize,
    first_two: [u8; 2],
    first_len: u8,
    saw_nul: bool,
}

impl WslTailBuffer {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            bytes: VecDeque::with_capacity(limit.min(64 * 1024)),
            limit,
            dropped_bytes: 0,
            first_two: [0, 0],
            first_len: 0,
            saw_nul: false,
        }
    }

    pub(crate) fn push(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        for &b in data {
            if self.first_len < 2 {
                self.first_two[self.first_len as usize] = b;
                self.first_len += 1;
            } else {
                break;
            }
        }
        if !self.saw_nul && data.contains(&0) {
            self.saw_nul = true;
        }
        if self.limit == 0 {
            self.dropped_bytes = self.dropped_bytes.saturating_add(data.len());
            return;
        }
        if data.len() >= self.limit {
            let evicted = self.bytes.len().saturating_add(data.len() - self.limit);
            self.dropped_bytes = self.dropped_bytes.saturating_add(evicted);
            self.bytes.clear();
            self.bytes.extend(&data[data.len() - self.limit..]);
            return;
        }
        let overflow = self
            .bytes
            .len()
            .saturating_add(data.len())
            .saturating_sub(self.limit);
        if overflow > 0 {
            self.bytes.drain(..overflow);
            self.dropped_bytes = self.dropped_bytes.saturating_add(overflow);
        }
        self.bytes.extend(data);
    }

    pub(crate) fn to_decoded_string(&self) -> String {
        if self.bytes.is_empty() {
            return String::new();
        }
        let mut raw = Vec::with_capacity(self.bytes.len());
        let (front, back) = self.bytes.as_slices();
        raw.extend_from_slice(front);
        raw.extend_from_slice(back);

        let has_bom = self.first_len == 2 && self.first_two == [0xff, 0xfe];
        if has_bom || self.saw_nul {
            let start = (self.dropped_bytes & 1).min(raw.len());
            decode_utf16le_bytes(&raw[start..])
        } else {
            let mut start = 0usize;
            if self.dropped_bytes > 0 {
                while start < raw.len() && start < 3 && (raw[start] & 0b1100_0000) == 0b1000_0000 {
                    start += 1;
                }
            }
            let decoded = String::from_utf8_lossy(&raw[start..]);
            normalize_wsl_text(&decoded)
        }
    }
}

pub(crate) fn classify_wsl_problem_inner(output: &str) -> Option<&'static str> {
    if output.is_empty() {
        return None;
    }
    let lower = output.to_lowercase();
    if lower.contains("wsl_e_distro_not_found")
        || lower.contains("0x8004032d")
        || lower.contains("no distribution with the supplied name")
        || output.contains("没有具有所提供名称的分发")
    {
        return Some("not_found");
    }
    if lower.contains("wslregisterdistribution")
        || lower.contains("0x80070490")
        || lower.contains("create a default unix user")
        || lower.contains("enter new unix username")
        || lower.contains("installing, this may take a few minutes")
    {
        return Some("uninitialized");
    }
    if lower.contains("cannot reach 127.0.0.1:") || lower.contains("econnrefused") {
        return Some("refused");
    }
    None
}

pub(crate) fn is_wsl_unsupported_install_output_inner(output: &str) -> bool {
    if output.is_empty() {
        return false;
    }
    let lower = output.to_lowercase();
    lower.contains("needs glibc")
        || lower.contains("systems with musl")
        || lower.contains("has no package for")
        || lower.contains("cannot run the kettu daemon")
}

pub(crate) fn classify_wsl_discovery_output_inner(output: &str) -> Option<&'static str> {
    if output.is_empty() {
        return None;
    }
    let lower = output.to_lowercase();
    if lower.contains("has no installed distributions")
        || output.contains("没有已安装的分发")
        || output.contains("沒有已安裝的發佈版本")
        || output.contains("インストールされているディストリビューションはありません")
        || output.contains("설치된 배포판이 없습니다")
    {
        return Some("no_distros");
    }
    if lower.contains("not recognized as an internal or external command")
        || lower.contains("wsl is not installed")
        || lower.contains("windows subsystem for linux has no")
        || lower.contains("0x8007019e")
        || lower.contains("0x80040326")
    {
        return Some("wsl_missing");
    }
    None
}

pub(crate) fn parse_wsl_systemd_flag_inner(stdout: &str) -> Option<bool> {
    let mut systemd = None;
    for raw_line in stdout.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        let Some(rest) = line.strip_prefix("kettu-wsl ") else {
            continue;
        };
        let mut parts = rest.split(' ');
        let field = parts.next().unwrap_or("");
        let value = parts.next().unwrap_or("").trim();
        if field == "systemd" {
            if value == "1" {
                systemd = Some(true);
            } else if value == "0" {
                systemd = Some(false);
            }
        }
    }
    systemd
}

/// Builds the POSIX shell command that resolves Kettu's installed binary
/// without falling back to `exec ""`.
pub(crate) fn wsl_kettu_command(subcommand: &str) -> String {
    format!(
        "k=\"$HOME/.local/bin/kettu\"; [ -x \"$k\" ] || k=$(command -v kettu 2>/dev/null || true); [ -n \"$k\" ] || {{ echo \"kettu: command not found\" >&2; exit 127; }}; exec \"$k\" {subcommand}"
    )
}

pub(crate) fn validate_wsl_command(command: &str) -> std::result::Result<(), &'static str> {
    if command.is_empty() || command.contains(['\0', '\r', '\n']) {
        return Err("EINVAL: Invalid WSL executable");
    }
    // Never implicitly route batch files through cmd.exe on Windows.
    #[cfg(windows)]
    if std::path::Path::new(command)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
    {
        return Err("EINVAL: Invalid WSL executable");
    }
    Ok(())
}

pub(crate) fn validate_wsl_program_args(args: &[String]) -> std::result::Result<(), &'static str> {
    if args.len() > MAX_WSL_ARGS {
        return Err("EINVAL: Too many WSL arguments");
    }
    for arg in args {
        if arg.contains('\0') {
            return Err("EINVAL: WSL argument contains a NUL byte");
        }
    }
    Ok(())
}

pub(crate) fn validate_wsl_env(
    env: &BTreeMap<String, String>,
) -> std::result::Result<(), &'static str> {
    for (name, value) in env {
        if name.is_empty() || name.contains(['\0', '=']) || value.contains('\0') {
            return Err("EINVAL: Invalid WSL environment entry");
        }
    }
    Ok(())
}

/// Builds `wsl.exe` arguments that always use `--exec` (never `--`) so the
/// distribution's default shell never re-expands command lines, and validates
/// the distribution name to prevent option injection.
pub(crate) fn build_wsl_exec_args_inner(
    program_args: &[String],
    distro: &str,
    exec_command: &[String],
) -> std::result::Result<Vec<String>, &'static str> {
    validate_wsl_program_args(program_args)?;
    let Some(valid_distro) = parse_wsl_distro_name(distro) else {
        return Err("EINVAL: Invalid WSL distribution name");
    };
    if exec_command.is_empty() || program_args.len() + exec_command.len() + 5 > MAX_WSL_ARGS {
        return Err("EINVAL: Invalid WSL exec command");
    }
    for arg in exec_command {
        if arg.contains('\0') {
            return Err("EINVAL: WSL exec argument contains a NUL byte");
        }
    }

    let mut out = Vec::with_capacity(program_args.len() + 5 + exec_command.len());
    out.extend(program_args.iter().cloned());
    out.push("-d".to_string());
    out.push(valid_distro);
    out.push("--cd".to_string());
    out.push("~".to_string());
    out.push("--exec".to_string());
    out.extend(exec_command.iter().cloned());
    Ok(out)
}

pub(crate) fn build_wsl_command(
    command: &str,
    program_args: &[String],
    distro: &str,
    exec_command: &[String],
    env: Option<&BTreeMap<String, String>>,
    pipe_output: bool,
) -> std::result::Result<Command, &'static str> {
    validate_wsl_command(command)?;
    let full_args = build_wsl_exec_args_inner(program_args, distro, exec_command)?;
    if let Some(env_map) = env {
        validate_wsl_env(env_map)?;
    }

    let mut cmd = Command::new(command);
    cmd.args(&full_args)
        .stdin(Stdio::piped())
        .stdout(if pipe_output {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(if pipe_output {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .kill_on_drop(true);

    if let Some(env_map) = env {
        cmd.env_clear().envs(env_map).env("WSL_UTF8", "1");
    } else {
        cmd.env("WSL_UTF8", "1");
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.as_std_mut().process_group(0);
    }
    #[cfg(windows)]
    cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);

    Ok(cmd)
}

pub(crate) fn format_wsl_spawn_error(error: &io::Error) -> String {
    // Never include command paths, arguments, or environment values in errors.
    match error.kind() {
        io::ErrorKind::NotFound => "ENOENT: WSL executable not found".to_string(),
        io::ErrorKind::PermissionDenied => {
            "EACCES: Permission denied starting WSL executable".to_string()
        }
        io::ErrorKind::InvalidInput => "EINVAL: Invalid WSL process parameters".to_string(),
        kind => {
            let code = os_error_code(error);
            match error.raw_os_error() {
                Some(os_code) => {
                    format!("{code}: Failed to start WSL process ({kind:?}, os {os_code})")
                }
                None => format!("{code}: Failed to start WSL process ({kind:?})"),
            }
        }
    }
}

pub(crate) fn format_wsl_file_error(error: &io::Error) -> String {
    // Keep file paths out of error messages while preserving actionable OS codes.
    let code = os_error_code(error);
    match error.kind() {
        io::ErrorKind::NotFound => format!("{code}: Package file not found"),
        io::ErrorKind::PermissionDenied => {
            format!("{code}: Permission denied reading package file")
        }
        kind => format!("{code}: Failed to read package file ({kind:?})"),
    }
}

/// Owns a spawned WSL child process and its OS-level tree handle so teardown
/// only ever kills this child tree (never invoking `wsl --shutdown` or
/// `wsl --terminate`).
pub(crate) struct WslChildTreeGuard {
    child: Child,
    #[cfg(unix)]
    pid: Option<u32>,
    #[cfg(windows)]
    job: Option<crate::pty::windows_job::WindowsJobGroup>,
    reaped: bool,
}

impl WslChildTreeGuard {
    pub(crate) fn new(
        child: Child,
        #[cfg(unix)] pid: Option<u32>,
        #[cfg(windows)] job: Option<crate::pty::windows_job::WindowsJobGroup>,
    ) -> Self {
        Self {
            child,
            #[cfg(unix)]
            pid,
            #[cfg(windows)]
            job,
            reaped: false,
        }
    }

    pub(crate) async fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait().await?;
        self.reaped = true;
        Ok(status)
    }

    pub(crate) fn terminate_tree_force(&mut self) {
        #[cfg(unix)]
        if !self.reaped {
            if let Some(pid) = self.pid
                && let Ok(pgid) = libc::pid_t::try_from(pid)
                && pgid > 0
            {
                unsafe {
                    let _ = libc::kill(-pgid, libc::SIGKILL);
                    let _ = libc::kill(pgid, libc::SIGKILL);
                }
            }
            let _ = self.child.start_kill();
        }

        #[cfg(windows)]
        {
            let job_killed = self.job.as_ref().is_some_and(|job| job.terminate().is_ok());
            if !job_killed && !self.reaped {
                let _ = self.child.start_kill();
            }
        }

        #[cfg(not(any(unix, windows)))]
        if !self.reaped {
            let _ = self.child.start_kill();
        }
    }

    pub(crate) async fn terminate_and_reap(&mut self) -> Option<ExitStatus> {
        self.terminate_tree_force();
        if self.reaped {
            return None;
        }
        match tokio::time::timeout(KILL_REAP_GRACE, self.wait()).await {
            Ok(Ok(status)) => Some(status),
            Ok(Err(_)) | Err(_) => None,
        }
    }
}

impl Drop for WslChildTreeGuard {
    fn drop(&mut self) {
        if !self.reaped {
            self.terminate_tree_force();
        }
    }
}

pub(crate) async fn wait_true(rx: &mut tokio::sync::watch::Receiver<bool>) {
    let _ = rx.wait_for(|value| *value).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_buffer_preserves_utf16le_alignment_and_utf8_boundaries() {
        // UTF-16LE with BOM evicted past an odd boundary still decodes cleanly.
        let mut raw = vec![0xff, 0xfe];
        for unit in "ABCDEFGHIJ".encode_utf16() {
            raw.extend_from_slice(&unit.to_le_bytes());
        }
        let mut tail = WslTailBuffer::new(9); // odd limit forces odd dropped_bytes
        tail.push(&raw);
        assert_eq!(tail.to_decoded_string(), "GHIJ");

        // UTF-8 multi-byte character split at the front drops orphan continuation bytes.
        let mut utf8_tail = WslTailBuffer::new(5);
        utf8_tail.push("你好世界".as_bytes());
        assert_eq!(utf8_tail.to_decoded_string(), "界");
    }

    #[test]
    fn classifies_wsl_problems_and_discovery_outputs() {
        assert_eq!(
            classify_wsl_problem_inner("There is no distribution with the supplied name.\n"),
            Some("not_found")
        );
        assert_eq!(
            classify_wsl_problem_inner("没有具有所提供名称的分发"),
            Some("not_found")
        );
        assert_eq!(
            classify_wsl_problem_inner("Please create a default UNIX user account"),
            Some("uninitialized")
        );
        assert_eq!(
            classify_wsl_problem_inner("kettu bridge: cannot reach 127.0.0.1:41234 (ECONNREFUSED)"),
            Some("refused")
        );
        assert_eq!(classify_wsl_problem_inner("all good"), None);

        assert!(is_wsl_unsupported_install_output_inner(
            "kettu install: The Kettu daemon needs glibc"
        ));
        assert!(!is_wsl_unsupported_install_output_inner("network timeout"));

        assert_eq!(
            classify_wsl_discovery_output_inner("适用于 Linux 的 Windows 子系统没有已安装的分发。"),
            Some("no_distros")
        );
        assert_eq!(
            classify_wsl_discovery_output_inner("Error: 0x8007019e"),
            Some("wsl_missing")
        );
        assert_eq!(classify_wsl_discovery_output_inner("other error"), None);
    }

    #[test]
    fn validates_exec_args_and_rejects_injection_and_leaks() {
        let args = build_wsl_exec_args_inner(
            &["-e".into(), "script".into(), "--".into()],
            "Ubuntu-24.04",
            &["sh".into(), "-s".into()],
        )
        .unwrap();
        assert_eq!(
            args,
            vec![
                "-e",
                "script",
                "--",
                "-d",
                "Ubuntu-24.04",
                "--cd",
                "~",
                "--exec",
                "sh",
                "-s"
            ]
        );

        assert!(build_wsl_exec_args_inner(&[], "--shutdown", &["sh".into()]).is_err());
        assert!(build_wsl_exec_args_inner(&[], "Ubuntu\n", &["sh".into()]).is_err());
        assert!(build_wsl_exec_args_inner(&[], "Ubuntu", &[]).is_err());
        assert!(validate_wsl_command("").is_err());
        assert!(validate_wsl_command("wsl\n.exe").is_err());
        let env_err =
            validate_wsl_env(&BTreeMap::from([("BAD=K".into(), "secret".into())])).unwrap_err();
        assert!(!env_err.contains("secret"));

        let spawn_err = io::Error::new(io::ErrorKind::NotFound, "C:\\secret\\wsl.exe");
        let msg = format_wsl_spawn_error(&spawn_err);
        assert!(msg.starts_with("ENOENT:"));
        assert!(!msg.contains("secret"));
    }

    #[test]
    fn parses_systemd_flag() {
        assert_eq!(
            parse_wsl_systemd_flag_inner("kettu-wsl systemd 1\n"),
            Some(true)
        );
        assert_eq!(
            parse_wsl_systemd_flag_inner("kettu-wsl systemd 0\r\n"),
            Some(false)
        );
        assert_eq!(
            parse_wsl_systemd_flag_inner("kettu-ssh system Linux x86_64\n"),
            None
        );
    }
}
