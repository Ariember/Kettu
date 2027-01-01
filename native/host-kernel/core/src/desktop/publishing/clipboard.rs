//! Trusted OS clipboard writer for published page links and access codes.
//!
//! Mirrors `copyRecoveryCodeToClipboard()` in `native/desktop/preview/live-account-sync.ts`:
//! uses fixed OS binary locations, pipes bytes over stdin without a shell, bounds
//! runtime, and never includes copied text in error messages.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MAX_CLIPBOARD_BYTES: usize = 2_560;
const CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(5);

pub trait ClipboardCopy: Sync {
    fn copy(&self, text: &str, cancelled: &AtomicBool) -> Result<(), &'static str>;
}

pub struct SystemClipboard;

impl ClipboardCopy for SystemClipboard {
    fn copy(&self, text: &str, cancelled: &AtomicBool) -> Result<(), &'static str> {
        copy_trusted_ascii(text, cancelled)
    }
}

pub fn validate_clipboard_text(text: &str) -> Result<(), &'static str> {
    if text.is_empty()
        || text.len() > MAX_CLIPBOARD_BYTES
        || !text.bytes().all(|b| (0x20..=0x7e).contains(&b))
    {
        return Err("request_failed");
    }
    Ok(())
}

pub fn copy_trusted_ascii(text: &str, cancelled: &AtomicBool) -> Result<(), &'static str> {
    if cancelled.load(Ordering::Acquire) {
        return Err("operation_restricted");
    }
    validate_clipboard_text(text)?;
    copy_platform(text, cancelled)
}

#[cfg(windows)]
fn copy_platform(text: &str, cancelled: &AtomicBool) -> Result<(), &'static str> {
    use std::os::windows::process::CommandExt;
    use std::path::{Component, PathBuf, Prefix};

    let system = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|p| {
            p.is_absolute()
                && p.components().count() == 3
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case("Windows"))
                && matches!(
                    p.components().next(),
                    Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))
                )
        })
        .ok_or("request_failed")?;
    let mut cmd = Command::new(system.join("System32").join("clip.exe"));
    cmd.creation_flags(0x0800_0000);
    run_clipboard_command(&mut cmd, text.as_bytes(), cancelled)
}

#[cfg(target_os = "macos")]
fn copy_platform(text: &str, cancelled: &AtomicBool) -> Result<(), &'static str> {
    let mut cmd = Command::new("/usr/bin/pbcopy");
    run_clipboard_command(&mut cmd, text.as_bytes(), cancelled)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn copy_platform(text: &str, cancelled: &AtomicBool) -> Result<(), &'static str> {
    const CANDIDATES: &[(&str, &[&str])] = &[
        ("/usr/bin/wl-copy", &[]),
        ("/usr/bin/xclip", &["-selection", "clipboard"]),
        ("/usr/bin/xsel", &["--clipboard", "--input"]),
    ];
    for &(bin, args) in CANDIDATES {
        let mut cmd = Command::new(bin);
        cmd.args(args);
        if run_clipboard_command(&mut cmd, text.as_bytes(), cancelled).is_ok() {
            return Ok(());
        }
        if cancelled.load(Ordering::Acquire) {
            return Err("operation_restricted");
        }
    }
    Err("request_failed")
}

fn run_clipboard_command(
    cmd: &mut Command,
    bytes: &[u8],
    cancelled: &AtomicBool,
) -> Result<(), &'static str> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "request_failed")?;
    let written = child
        .stdin
        .take()
        .is_some_and(|mut pipe| pipe.write_all(bytes).is_ok());
    let deadline = Instant::now() + CLIPBOARD_TIMEOUT;
    while written && Instant::now() < deadline {
        if cancelled.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("operation_restricted");
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                return status.success().then_some(()).ok_or("request_failed");
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Err("request_failed")
}
