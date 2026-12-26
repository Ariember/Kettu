//! Native macOS screen-area capture for the composer, mirroring upstream
//! `src/main/area-capture.ts` and `src/renderer/src/app/area-capture.ts`.
//!
//! Strictly macOS-only: non-macOS platforms are no-ops. Uses `/usr/sbin/screencapture`
//! with `-i -t png` into a private `0o700` temporary directory, reads the PNG
//! bytes into memory, and deletes the temporary directory before returning.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use gpui::{Context, Window};

use crate::{Page, Workbench};

const SCREENCAPTURE_BIN: &str = "/usr/sbin/screencapture";
const PERMISSION_NOTICE_COOLDOWN: Duration = Duration::from_secs(12);

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AreaCaptureResult {
    Captured(Vec<u8>),
    NoPermission,
    Failed,
}

/// Whether the current OS supports native area capture (macOS only, per upstream).
pub(crate) const fn supported_platform() -> bool {
    cfg!(target_os = "macos")
}

/// Checks macOS Screen Recording permission via `CGPreflightScreenCaptureAccess()`
/// without triggering a system prompt, matching Electron's
/// `systemPreferences.getMediaAccessStatus('screen') === 'granted'`.
#[cfg(target_os = "macos")]
pub(crate) fn may_record_screen() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
    }
    // SAFETY: `CGPreflightScreenCaptureAccess` takes no arguments, has no
    // preconditions, and returns a plain boolean permission status.
    unsafe { CGPreflightScreenCaptureAccess() }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn may_record_screen() -> bool {
    false
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create(base: &Path) -> io::Result<Self> {
        let path = create_private_temp_dir(base)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn create_private_temp_dir(base: &Path) -> io::Result<PathBuf> {
    let pid = std::process::id();
    for _ in 0..32 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce: u64 = fastrand::u64(..);
        let candidate = base.join(format!("kettu-capture-{pid}-{seq}-{nonce:016x}"));
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt as _;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        match builder.create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a private capture folder",
    ))
}

/// Core capture pipeline with injectable runner and permission check so unit
/// tests verify every branch without touching the live desktop.
pub(crate) fn run_capture_with<F>(
    platform_is_mac: bool,
    temp_base: &Path,
    may_record: bool,
    aborted: &AtomicBool,
    run: F,
) -> Option<AreaCaptureResult>
where
    F: FnOnce(&Path) -> io::Result<String>,
{
    if !platform_is_mac || aborted.load(Ordering::SeqCst) {
        return None;
    }
    if !may_record {
        return Some(AreaCaptureResult::NoPermission);
    }
    let dir = match TempDirGuard::create(temp_base) {
        Ok(dir) => dir,
        Err(_) => return Some(AreaCaptureResult::Failed),
    };
    if aborted.load(Ordering::SeqCst) {
        return None;
    }
    let file = dir.path().join("area.png");
    let stderr = match run(&file) {
        Ok(stderr) => stderr,
        Err(_) => {
            return if aborted.load(Ordering::SeqCst) {
                None
            } else {
                Some(AreaCaptureResult::Failed)
            };
        }
    };
    if aborted.load(Ordering::SeqCst) {
        return None;
    }
    match fs::read(&file) {
        Ok(bytes) if !bytes.is_empty() => Some(AreaCaptureResult::Captured(bytes)),
        Err(err) if err.kind() != io::ErrorKind::NotFound => Some(AreaCaptureResult::Failed),
        Ok(_) | Err(_) => {
            // Esc leaves no file and says nothing; a capture failure names the reason.
            stderr_indicates_capture_failure(&stderr).then_some(AreaCaptureResult::Failed)
        }
    }
}

fn stderr_indicates_capture_failure(stderr: &str) -> bool {
    stderr
        .to_ascii_lowercase()
        .contains("could not create image")
}

fn run_native_screencapture(
    file: &Path,
    aborted: &AtomicBool,
    child_pid: &Mutex<Option<u32>>,
) -> io::Result<String> {
    if aborted.load(Ordering::SeqCst) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "aborted"));
    }
    let mut child = Command::new(SCREENCAPTURE_BIN)
        .args(["-i", "-t", "png"])
        .arg(file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let pid = child.id();
    if let Ok(mut slot) = child_pid.lock() {
        *slot = Some(pid);
    }
    if aborted.load(Ordering::SeqCst) {
        let _ = child.kill();
    }
    let output = child.wait_with_output();
    if let Ok(mut slot) = child_pid.lock()
        && *slot == Some(pid)
    {
        *slot = None;
    }
    // A cancelled picker may exit with a non-zero status; only a spawn/wait I/O
    // failure is returned as Err, matching upstream `runScreencapture`.
    output.map(|out| String::from_utf8_lossy(&out.stderr).into_owned())
}

#[cfg(unix)]
fn terminate_pid(pid: u32) {
    let _ = Command::new("/bin/kill")
        .args(["-TERM", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(unix))]
fn terminate_pid(_pid: u32) {}

/// Manages single-flight capture state, shutdown cancellation, and permission
/// notice throttling.
#[derive(Default)]
pub(crate) struct AreaCaptureRunner {
    running: Arc<AtomicBool>,
    aborted: Arc<AtomicBool>,
    child_pid: Arc<Mutex<Option<u32>>>,
    permission_notice_until: Option<Instant>,
}

impl AreaCaptureRunner {
    fn try_begin(&mut self) -> Option<CaptureLease> {
        if self
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return None;
        }
        self.aborted.store(false, Ordering::SeqCst);
        Some(CaptureLease {
            running: Arc::clone(&self.running),
            aborted: Arc::clone(&self.aborted),
            child_pid: Arc::clone(&self.child_pid),
        })
    }

    pub(crate) fn should_show_permission_notice(&mut self, now: Instant) -> bool {
        if self
            .permission_notice_until
            .is_some_and(|until| now < until)
        {
            return false;
        }
        self.permission_notice_until = Some(now + PERMISSION_NOTICE_COOLDOWN);
        true
    }

    pub(crate) fn abort(&self) {
        self.aborted.store(true, Ordering::SeqCst);
        if let Ok(mut slot) = self.child_pid.lock()
            && let Some(pid) = slot.take()
        {
            terminate_pid(pid);
        }
    }
}

impl Drop for AreaCaptureRunner {
    fn drop(&mut self) {
        self.abort();
    }
}

struct CaptureLease {
    running: Arc<AtomicBool>,
    aborted: Arc<AtomicBool>,
    child_pid: Arc<Mutex<Option<u32>>>,
}

impl Drop for CaptureLease {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

impl Workbench {
    /// Starts an interactive macOS screen-area capture off the UI thread and
    /// delivers the resulting PNG into the active composer.
    ///
    /// No-op on non-macOS, in remote workspaces, in preview/demo scenes, in
    /// unit tests, or while another capture picker is already open.
    pub(crate) fn start_area_capture(
        &mut self,
        bring_to_front: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !supported_platform() || self.is_remote_workspace() || self.demo || cfg!(test) {
            return;
        }
        let Some(lease) = self.live_settings.hotkeys.capture.try_begin() else {
            return;
        };
        let background = cx.background_executor().clone();
        let temp_base = std::env::temp_dir();
        cx.spawn_in(window, async move |this, cx| {
            let result = background
                .spawn(async move {
                    let _lease = lease;
                    let may_record = may_record_screen();
                    run_capture_with(
                        supported_platform(),
                        &temp_base,
                        may_record,
                        &_lease.aborted,
                        |file| run_native_screencapture(file, &_lease.aborted, &_lease.child_pid),
                    )
                })
                .await;
            let Some(result) = result else {
                return;
            };
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.deliver_area_capture(result, bring_to_front, window, cx);
                });
            });
        })
        .detach();
    }

    fn deliver_area_capture(
        &mut self,
        result: AreaCaptureResult,
        bring_to_front: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            AreaCaptureResult::Captured(png) => {
                if bring_to_front {
                    cx.activate(true);
                    window.activate_window();
                }
                let needs_new_session = self.page != Page::Chat
                    || self
                        .sessions
                        .get(self.active)
                        .is_none_or(|session| session.archived);
                if needs_new_session {
                    let project = self.new_session_shortcut_project();
                    self.new_session(project, window, cx);
                }
                if !self.attach_screenshot_png(self.active, png, cx) {
                    return;
                }
                if self.overlay.is_some() {
                    self.notice(
                        self.theme
                            .tr("Screenshot attached to the composer", "截图已附加到输入框"),
                        cx,
                    );
                } else {
                    self.composer.focus(window, cx);
                }
            }
            AreaCaptureResult::NoPermission => {
                if self
                    .live_settings
                    .hotkeys
                    .capture
                    .should_show_permission_notice(Instant::now())
                {
                    if bring_to_front {
                        cx.activate(true);
                        window.activate_window();
                    }
                    self.notice(
                        self.theme.tr(
                            "Allow Screen Recording in Privacy & Security › Screen & System Audio Recording, then reopen Kettu.",
                            "截取区域需要屏幕录制权限：请在“隐私与安全性 › 录屏与系统录音”里打开 Kettu，然后重新打开 Kettu。",
                        ),
                        cx,
                    );
                    self.request_computer_permission("screen-recording", cx);
                }
            }
            AreaCaptureResult::Failed => {
                self.notice(
                    self.theme.tr("Could not take the screenshot", "无法截图"),
                    cx,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_never_invokes_the_area_picker() {
        let base = tempfile::tempdir().unwrap();
        let aborted = AtomicBool::new(false);
        let result = run_capture_with(supported_platform(), base.path(), true, &aborted, |_| {
            panic!("unexpected picker on Windows")
        });
        assert_eq!(result, None);
        assert!(fs::read_dir(base.path()).unwrap().next().is_none());
    }
}
