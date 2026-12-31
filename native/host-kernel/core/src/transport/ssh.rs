//! Shared SSH subprocess validation, loopback `-W` enforcement, std `Command`
//! construction, sanitized spawn errors, and bounded diagnostic/output buffers.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::process::{Command, Stdio};

pub const MAX_ARGS: usize = 1024;
pub const STDOUT_CHUNK_BYTES: usize = 16 * 1024;
pub const STDERR_CHUNK_BYTES: usize = 8 * 1024;
pub const MIN_STDERR_BYTES: usize = 4 * 1024;
pub const DEFAULT_STDERR_BYTES: usize = 256 * 1024;
pub const MAX_STDERR_BYTES: usize = 1024 * 1024;
pub const DEFAULT_EXIT_DRAIN_MS: u32 = 1_000;
pub const MAX_EXIT_DRAIN_MS: u32 = 30_000;
pub const DEFAULT_MASTER_FD_GRACE_MS: u32 = 250;
pub const MAX_MASTER_FD_GRACE_MS: u32 = 30_000;
pub const READ_CHUNK_BYTES: usize = 8 * 1024;

pub fn validate_command(command: &str) -> Result<(), &'static str> {
    if command.is_empty() || command.contains(['\0', '\r', '\n']) {
        return Err("EINVAL: Invalid SSH executable");
    }
    Ok(())
}

pub fn validate_args(args: &[String]) -> Result<(), &'static str> {
    if args.len() > MAX_ARGS {
        return Err("EINVAL: Too many SSH arguments");
    }
    for arg in args {
        if arg.contains('\0') {
            return Err("EINVAL: SSH argument contains a NUL byte");
        }
    }
    Ok(())
}

pub fn validate_env(env: &BTreeMap<String, String>) -> Result<(), &'static str> {
    for (name, value) in env {
        if name.is_empty() || name.contains(['\0', '=']) || value.contains('\0') {
            return Err("EINVAL: Invalid SSH environment entry");
        }
    }
    Ok(())
}

pub fn validate_ssh_spawn_params(
    command: &str,
    args: &[String],
    env: Option<&BTreeMap<String, String>>,
) -> Result<(), &'static str> {
    validate_command(command)?;
    validate_args(args)?;
    if let Some(env) = env {
        validate_env(env)?;
    }
    Ok(())
}

/// Validates SSH subprocess inputs and constructs a configured `std::process::Command`
/// with piped stdout/stderr, null stdin, optional clean environment, and `CREATE_NO_WINDOW`
/// on Windows.
pub fn build_std_ssh_command(
    command: &str,
    args: &[String],
    env: Option<&BTreeMap<String, String>>,
) -> Result<Command, &'static str> {
    validate_ssh_spawn_params(command, args, env)?;
    let mut client = Command::new(command);
    client
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(env) = env {
        client.env_clear().envs(env);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        client.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    Ok(client)
}

pub fn clamp_stderr_limit(max_stderr_bytes: Option<u32>) -> usize {
    max_stderr_bytes
        .map_or(DEFAULT_STDERR_BYTES, |limit| limit as usize)
        .clamp(MIN_STDERR_BYTES, MAX_STDERR_BYTES)
}

pub fn clamp_exit_drain_ms(exit_drain_ms: Option<u32>) -> u64 {
    u64::from(
        exit_drain_ms
            .unwrap_or(DEFAULT_EXIT_DRAIN_MS)
            .min(MAX_EXIT_DRAIN_MS),
    )
}

pub fn clamp_master_fd_grace_ms(master_fd_grace_ms: Option<u32>) -> u32 {
    master_fd_grace_ms
        .unwrap_or(DEFAULT_MASTER_FD_GRACE_MS)
        .min(MAX_MASTER_FD_GRACE_MS)
}

pub fn is_loopback_forward_target(target: &str, managed: bool) -> bool {
    let port_str = if let Some(rest) = target.strip_prefix("127.0.0.1:") {
        rest
    } else if let Some(rest) = target.strip_prefix("[::1]:") {
        rest
    } else if managed && let Some(rest) = target.strip_prefix("localhost:") {
        rest
    } else {
        return false;
    };
    if port_str.is_empty() || port_str.starts_with('0') {
        return false;
    }
    if !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    port_str.parse::<u16>().is_ok_and(|port| port >= 1)
}

fn ssh_option_takes_value(flag: &str) -> bool {
    matches!(
        flag,
        "-B" | "-b"
            | "-c"
            | "-D"
            | "-E"
            | "-e"
            | "-F"
            | "-I"
            | "-i"
            | "-J"
            | "-L"
            | "-l"
            | "-m"
            | "-O"
            | "-o"
            | "-P"
            | "-p"
            | "-Q"
            | "-R"
            | "-S"
            | "-w"
    )
}

/// Validates SSH `-W` forwarding options against the allowed loopback policy for `purpose`.
pub fn validate_ssh_forward_args(args: &[String], purpose: &str) -> Result<(), &'static str> {
    let managed = purpose == "managed";
    if !matches!(purpose, "daemon" | "managed" | "command") {
        return Err("EINVAL: Invalid SSH operation");
    }
    let mut forward_count = 0usize;
    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg == "--" {
            break;
        }
        if arg == "-W" {
            let Some(target) = args.get(index + 1) else {
                return Err("EINVAL: SSH tunnel -W option requires a destination");
            };
            if !is_loopback_forward_target(target, managed) {
                return Err("EINVAL: SSH tunnel destination must be daemon loopback");
            }
            forward_count += 1;
            index += 2;
            continue;
        }
        if let Some(target) = arg.strip_prefix("-W") {
            if !is_loopback_forward_target(target, managed) {
                return Err("EINVAL: SSH tunnel destination must be daemon loopback");
            }
            forward_count += 1;
            index += 1;
            continue;
        }
        if ssh_option_takes_value(arg) {
            index += 2;
            continue;
        }
        index += 1;
    }

    if purpose != "command" {
        if forward_count == 0 {
            return Err("EINVAL: SSH tunnel requires a loopback -W destination");
        }
        if forward_count > 1 {
            return Err("EINVAL: SSH tunnel accepts only one -W destination");
        }
    }
    Ok(())
}

/// Formats an OS spawn failure without leaking paths, arguments, or environment values.
pub fn format_spawn_error(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "ENOENT: SSH executable not found".to_string(),
        io::ErrorKind::PermissionDenied => {
            "EACCES: Permission denied starting SSH executable".to_string()
        }
        io::ErrorKind::InvalidInput => "EINVAL: Invalid SSH process parameters".to_string(),
        kind => match error.raw_os_error() {
            Some(os_code) => format!("EIO: Failed to start SSH process ({kind:?}, os {os_code})"),
            None => format!("EIO: Failed to start SSH process ({kind:?})"),
        },
    }
}

/// Fixed-capacity ring buffer preserving the latest UTF-8 tail of SSH stderr diagnostics.
pub struct TailBuffer {
    bytes: VecDeque<u8>,
    limit: usize,
}

impl TailBuffer {
    pub fn new(limit: usize) -> Self {
        Self {
            bytes: VecDeque::with_capacity(limit.min(64 * 1024)),
            limit,
        }
    }

    pub fn push(&mut self, data: &[u8]) {
        if self.limit == 0 || data.is_empty() {
            return;
        }
        if data.len() >= self.limit {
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
        }
        self.bytes.extend(data);
    }

    pub fn to_utf8_string(&self) -> String {
        let mut raw = Vec::with_capacity(self.bytes.len());
        let (front, back) = self.bytes.as_slices();
        raw.extend_from_slice(front);
        raw.extend_from_slice(back);
        let mut start = 0usize;
        while start < raw.len() && start < 3 && (raw[start] & 0b1100_0000) == 0b1000_0000 {
            start += 1;
        }
        String::from_utf8_lossy(&raw[start..]).into_owned()
    }
}

/// Bounded stdout/stderr accumulator tracking exact limits and truncation.
pub struct BoundedOutput {
    pub bytes: Vec<u8>,
    limit: usize,
    pub truncated: bool,
}

impl BoundedOutput {
    pub fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
            truncated: false,
        }
    }

    pub fn append(&mut self, chunk: &[u8]) {
        let available = self.limit - self.bytes.len();
        self.bytes
            .extend_from_slice(&chunk[..available.min(chunk.len())]);
        self.truncated |= chunk.len() > available;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn validates_loopback_forward_args_and_spawn_params() {
        assert!(validate_command("ssh").is_ok());
        assert!(validate_command("ssh\n-V").is_err());
        assert!(validate_args(&vec_strings(&["-T", "--", "host"])).is_ok());
        assert!(validate_args(&vec_strings(&["bad\0arg"])).is_err());
        assert!(
            validate_env(&BTreeMap::from([("BAD=K".into(), "secret".into())]))
                .unwrap_err()
                .starts_with("EINVAL:")
        );
        assert!(build_std_ssh_command("ssh", &vec_strings(&["-V"]), None).is_ok());
        assert!(build_std_ssh_command("", &[], None).is_err());

        assert!(is_loopback_forward_target("127.0.0.1:4242", false));
        assert!(is_loopback_forward_target("[::1]:65535", false));
        assert!(is_loopback_forward_target("localhost:22", true));
        assert!(!is_loopback_forward_target("localhost:22", false));
        assert!(!is_loopback_forward_target("10.0.0.1:22", true));

        let valid = vec_strings(&[
            "-T",
            "-W",
            "127.0.0.1:9001",
            "-i",
            "/home/user/.ssh/-Wkey",
            "--",
            "user@host",
        ]);
        assert!(validate_ssh_forward_args(&valid, "daemon").is_ok());
        assert!(
            validate_ssh_forward_args(
                &vec_strings(&["-T", "-W", "10.0.0.2:9001", "--", "host"]),
                "daemon",
            )
            .is_err()
        );
    }

    #[test]
    fn tail_buffer_bounded_output_and_spawn_error_hold_invariants() {
        let mut tail = TailBuffer::new(5);
        tail.push("你好世界".as_bytes());
        assert_eq!(tail.to_utf8_string(), "界");

        let mut out = BoundedOutput::new(4);
        out.append(b"abcd");
        assert!(!out.truncated);
        out.append(b"e");
        assert!(out.truncated);
        assert_eq!(out.bytes, b"abcd");

        let err = format_spawn_error(&io::Error::new(io::ErrorKind::NotFound, "/secret/ssh"));
        assert!(err.starts_with("ENOENT:"));
        assert!(!err.contains("secret"));
    }
}
