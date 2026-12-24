//! Windows isolated WebView2 card window running on a dedicated COM STA thread.
//!
//! Security boundary:
//! - Runs on its own STA thread with its own message pump (never blocks GPUI,
//!   never calls global quit).
//! - Links `WebView2LoaderStatic.lib` statically on MSVC and refuses custom
//!   `WEBVIEW2_BROWSER_EXECUTABLE_FOLDER` overrides.
//! - Uses a fresh exclusive per-window temporary user data folder with InPrivate
//!   mode enabled and OS SSO / extensions / autofill / crash-upload disabled.
//! - Installs all settings and event guards BEFORE loading the trusted parent
//!   shell via `NavigateToString`; any missing isolation API fails closed.
//! - Allows only the single initial `NavigateToString` load and `about:srcdoc` /
//!   `about:blank` subframes; blocks all external network/file/scheme requests,
//!   popups, downloads, permissions, dialogs, drag-drop, context menus,
//!   devtools, host objects, and browser accelerator keys.
//! - Accepts at most one validated top-level `WebMessageReceived` JSON string
//!   matching the expected 64-hex bridge token and `<= 128 KiB`, then closes.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::fs;
use std::mem::size_of;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use tempfile::TempDir;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, BasicAuthenticationRequestedEventHandler,
    CallDevToolsProtocolMethodCompletedHandler, ClientCertificateRequestedEventHandler,
    ContextMenuRequestedEventHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    DownloadStartingEventHandler, FrameChildFrameCreatedEventHandler, FrameCreatedEventHandler,
    FrameNavigationStartingEventHandler, FramePermissionRequestedEventHandler,
    FrameScreenCaptureStartingEventHandler, LaunchingExternalUriSchemeEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, NotificationReceivedEventHandler,
    PermissionRequestedEventHandler, ProcessFailedEventHandler, SaveAsUIShowingEventHandler,
    ScreenCaptureStartingEventHandler, ScriptDialogOpeningEventHandler,
    WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
    WindowCloseRequestedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetClientRect, GetWindowLongPtrW, IDC_ARROW, LoadCursorW, MINMAXINFO, MSG,
    MsgWaitForMultipleObjects, PM_NOREMOVE, PM_REMOVE, PeekMessageW, PostMessageW,
    PostThreadMessageW, QS_ALLINPUT, RegisterClassExW, SW_SHOWNORMAL, SetForegroundWindow,
    SetWindowLongPtrW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_DESTROY,
    WM_GETMINMAXINFO, WM_QUIT, WM_SIZE, WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};
use windows::core::{BOOL, Interface, PCWSTR, PWSTR, w};

use super::protocol::{
    self, CANCEL_JSON, ERR_AGENT_UNAVAILABLE, ERR_OPERATION_RESTRICTED, ERR_REQUEST_FAILED,
    WebResourceKind,
};

const WM_CLOSE_REQUESTED: u32 = WM_APP + 1;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_WIDTH_PX: i32 = 920;
const DEFAULT_HEIGHT_PX: i32 = 720;
const MIN_WIDTH_PX: i32 = 420;
const MIN_HEIGHT_PX: i32 = 320;
const TITLE_EN: &str = "Kettu Interactive Card";
const TITLE_ZH: &str = "Kettu \u{4ea4}\u{4e92}\u{5361}\u{7247}";
const WINDOW_CLASS_NAME: PCWSTR = w!("KettuGenUiIsolatedCardWindow");

// Chromium engine arguments scoped strictly to this isolated InPrivate WebView2
// process: block DNS lookups, force WebRTC away from direct UDP/local IPs, route
// any non-local/IP-literal transport to an unbindable proxy port, and disable
// background/sync/Cast networking without touching system or user profiles.
const ISOLATED_BROWSER_ARGS: &str = concat!(
    "--disable-background-networking ",
    "--disable-sync ",
    "--disable-component-update ",
    "--no-first-run ",
    "--disable-features=MediaRouter ",
    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp ",
    "--host-resolver-rules=\"MAP * ~NOTFOUND\" ",
    "--proxy-server=\"http://127.0.0.1:0\" ",
    "--proxy-bypass-list=\"<-loopback>\""
);

// Pre-document engine script injected into every frame before any author script
// executes. Locks down WebRTC, raw network/worker transports, File System Access,
// and `<input type="file">` picker activation while keeping offline SVG/Canvas,
// `data:`/`blob:` media, standard form inputs, and `postMessage` intact.
const OFFLINE_LOCKDOWN_SCRIPT: &str = r#"(function () {
  'use strict';
  function disableProp(target, prop) {
    if (!target) return;
    try {
      Object.defineProperty(target, prop, {
        value: undefined,
        writable: false,
        enumerable: false,
        configurable: false
      });
    } catch (_) {}
  }

  var globalDisabled = [
    'RTCPeerConnection',
    'webkitRTCPeerConnection',
    'mozRTCPeerConnection',
    'RTCDataChannel',
    'RTCSessionDescription',
    'RTCIceCandidate',
    'RTCRtpSender',
    'RTCRtpReceiver',
    'RTCRtpTransceiver',
    'RTCPeerConnectionIceEvent',
    'RTCDataChannelEvent',
    'WebSocket',
    'WebTransport',
    'EventSource',
    'Worker',
    'SharedWorker',
    'ServiceWorkerContainer',
    'showOpenFilePicker',
    'showSaveFilePicker',
    'showDirectoryPicker',
    'FileSystemFileHandle',
    'FileSystemDirectoryHandle',
    'FileSystemWritableFileStream'
  ];
  for (var i = 0; i < globalDisabled.length; i++) {
    disableProp(globalThis, globalDisabled[i]);
  }

  var navDisabled = [
    'sendBeacon',
    'mediaDevices',
    'usb',
    'hid',
    'serial',
    'bluetooth',
    'geolocation',
    'credentials',
    'serviceWorker',
    'share'
  ];
  var navProto = typeof Navigator !== 'undefined' ? Navigator.prototype : null;
  for (var j = 0; j < navDisabled.length; j++) {
    disableProp(navProto, navDisabled[j]);
    if (typeof navigator !== 'undefined') {
      disableProp(navigator, navDisabled[j]);
    }
  }

  function isFileInput(el) {
    return (
      typeof HTMLInputElement !== 'undefined' &&
      el instanceof HTMLInputElement &&
      String(el.type || '').toLowerCase() === 'file'
    );
  }

  function isFileLabel(el) {
    return (
      typeof HTMLLabelElement !== 'undefined' &&
      el instanceof HTMLLabelElement &&
      isFileInput(el.control)
    );
  }

  if (typeof HTMLInputElement !== 'undefined' && HTMLInputElement.prototype) {
    var origShowPicker = HTMLInputElement.prototype.showPicker;
    if (typeof origShowPicker === 'function') {
      try {
        Object.defineProperty(HTMLInputElement.prototype, 'showPicker', {
          value: function () {
            if (isFileInput(this)) {
              throw new DOMException('File picker is disabled in isolated cards', 'NotAllowedError');
            }
            return origShowPicker.apply(this, arguments);
          },
          writable: false,
          configurable: false
        });
      } catch (_) {}
    }
  }

  if (typeof HTMLElement !== 'undefined' && HTMLElement.prototype) {
    var origClick = HTMLElement.prototype.click;
    if (typeof origClick === 'function') {
      try {
        Object.defineProperty(HTMLElement.prototype, 'click', {
          value: function () {
            if (isFileInput(this) || isFileLabel(this)) {
              return;
            }
            return origClick.apply(this, arguments);
          },
          writable: false,
          configurable: false
        });
      } catch (_) {}
    }
  }

  window.addEventListener(
    'click',
    function (ev) {
      var path = typeof ev.composedPath === 'function' ? ev.composedPath() : [ev.target];
      for (var k = 0; k < path.length; k++) {
        var node = path[k];
        if (isFileInput(node) || isFileLabel(node)) {
          ev.preventDefault();
          ev.stopImmediatePropagation();
          return;
        }
      }
    },
    true
  );
})();"#;

#[derive(Clone, Copy)]
pub(super) struct OpenOptions {
    pub(super) show_window: bool,
    pub(super) startup_timeout: Duration,
}

impl Default for OpenOptions {
    fn default() -> Self {
        Self {
            show_window: true,
            startup_timeout: STARTUP_TIMEOUT,
        }
    }
}

#[derive(Default)]
struct ShutdownTarget {
    surface: crate::inline_surface::Surface,
    thread_id: u32,
    hwnd: isize,
}

pub struct WindowGuard {
    stop_flag: Arc<AtomicBool>,
    target: Arc<Mutex<ShutdownTarget>>,
    closed: Arc<(Mutex<bool>, Condvar)>,
}

impl WindowGuard {
    pub(crate) fn surface(&self) -> crate::inline_surface::Surface {
        self.target.lock().unwrap().surface.clone()
    }

    fn request_stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        let (thread_id, hwnd_raw) = match self.target.lock() {
            Ok(guard) => (guard.thread_id, guard.hwnd),
            Err(poisoned) => {
                let guard = poisoned.into_inner();
                (guard.thread_id, guard.hwnd)
            }
        };
        if hwnd_raw != 0 {
            // SAFETY: `hwnd_raw` is posted asynchronously; if the window already
            // closed, Win32 returns an error which we ignore.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(hwnd_raw as *mut core::ffi::c_void)),
                    WM_CLOSE_REQUESTED,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        if thread_id != 0 {
            // SAFETY: `PostThreadMessageW` safely wakes the dedicated STA pump
            // or returns an error if the thread already exited.
            unsafe {
                let _ = PostThreadMessageW(thread_id, WM_CLOSE_REQUESTED, WPARAM(0), LPARAM(0));
            }
        }
    }

    #[cfg(test)]
    pub(super) fn wait_closed(&self, timeout: Duration) -> bool {
        let (lock, cvar) = &*self.closed;
        let Ok(mut done) = lock.lock() else {
            return true;
        };
        if *done {
            return true;
        }
        let deadline = Instant::now() + timeout;
        while !*done {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let Ok((guard, _)) = cvar.wait_timeout(done, deadline - now) else {
                return true;
            };
            done = guard;
        }
        true
    }
}

impl fmt::Debug for WindowGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let closed = self.closed.0.lock().map(|guard| *guard).unwrap_or(true);
        f.debug_struct("WindowGuard")
            .field("stop_requested", &self.stop_flag.load(Ordering::Acquire))
            .field("closed", &closed)
            .finish()
    }
}

impl Drop for WindowGuard {
    fn drop(&mut self) {
        self.request_stop();
    }
}

type EventRx = Receiver<Result<String, &'static str>>;
type EventTx = Sender<Result<String, &'static str>>;

pub fn open_inline(
    document: String,
    bridge_token: String,
    zh: bool,
) -> Result<(WindowGuard, EventRx), &'static str> {
    open_with_options(
        document,
        bridge_token,
        zh,
        OpenOptions {
            show_window: false,
            ..OpenOptions::default()
        },
    )
}

pub fn open(
    document: String,
    bridge_token: String,
    zh: bool,
) -> Result<(WindowGuard, EventRx), &'static str> {
    open_with_options(document, bridge_token, zh, OpenOptions::default())
}

pub(super) fn open_with_options(
    document: String,
    bridge_token: String,
    zh: bool,
    options: OpenOptions,
) -> Result<(WindowGuard, EventRx), &'static str> {
    protocol::validate_open_inputs(&document, &bridge_token)?;

    let (tx, rx) = async_channel::bounded(2);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let target = Arc::new(Mutex::new(ShutdownTarget::default()));
    let closed = Arc::new((Mutex::new(false), Condvar::new()));

    let worker_stop = Arc::clone(&stop_flag);
    let worker_target = Arc::clone(&target);
    let worker_closed = Arc::clone(&closed);

    thread::Builder::new()
        .name("kettu-genui-webview".to_string())
        .spawn(move || {
            run_worker(
                document,
                bridge_token,
                zh,
                options,
                tx,
                worker_stop,
                worker_target,
                worker_closed,
            );
        })
        .map_err(|_| ERR_REQUEST_FAILED)?;

    Ok((
        WindowGuard {
            stop_flag,
            target,
            closed,
        },
        rx,
    ))
}

struct ComStaGuard;

impl ComStaGuard {
    fn init() -> Result<Self, &'static str> {
        // SAFETY: Called once at the start of our dedicated worker thread before
        // any COM / WebView2 calls; paired with `CoUninitialize` in `Drop`.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_err() {
            return Err(ERR_REQUEST_FAILED);
        }
        Ok(Self)
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        // SAFETY: Balances the successful `CoInitializeEx` on this exact STA thread.
        unsafe {
            CoUninitialize();
        }
    }
}

struct WindowState {
    emitter: RefCell<Option<EventTx>>,
    should_exit: Cell<bool>,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    min_width: Cell<i32>,
    min_height: Cell<i32>,
}

impl WindowState {
    fn new(tx: EventTx, min_width: i32, min_height: i32) -> Self {
        Self {
            emitter: RefCell::new(Some(tx)),
            should_exit: Cell::new(false),
            controller: RefCell::new(None),
            min_width: Cell::new(min_width),
            min_height: Cell::new(min_height),
        }
    }

    fn emit_once(&self, outcome: Result<String, &'static str>) {
        if let Some(tx) = self.emitter.borrow_mut().take() {
            let _ = tx.try_send(outcome);
        }
    }

    fn finish(&self, outcome: Result<String, &'static str>) {
        self.emit_once(outcome);
        self.should_exit.set(true);
    }

    fn resize_controller(&self, hwnd: HWND) {
        if let Some(controller) = self.controller.borrow().as_ref() {
            let mut rect = RECT::default();
            // SAFETY: `hwnd` is the live window owned by this STA thread and
            // `rect` is a valid out-pointer.
            unsafe {
                if GetClientRect(hwnd, &mut rect).is_ok() {
                    let _ = controller.SetBounds(rect);
                }
            }
        }
    }
}

struct ClosedNotifier {
    closed: Arc<(Mutex<bool>, Condvar)>,
    target: Arc<Mutex<ShutdownTarget>>,
}

impl Drop for ClosedNotifier {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.target.lock() {
            guard.hwnd = 0;
            guard.thread_id = 0;
        }
        let (lock, cvar) = &*self.closed;
        if let Ok(mut done) = lock.lock() {
            *done = true;
            cvar.notify_all();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_worker(
    mut document: String,
    mut bridge_token: String,
    zh: bool,
    options: OpenOptions,
    tx: EventTx,
    stop_flag: Arc<AtomicBool>,
    target: Arc<Mutex<ShutdownTarget>>,
    closed: Arc<(Mutex<bool>, Condvar)>,
) {
    let _notifier = ClosedNotifier {
        closed,
        target: Arc::clone(&target),
    };
    let state = Rc::new(WindowState::new(tx, MIN_WIDTH_PX, MIN_HEIGHT_PX));

    // Create this thread's Win32 message queue before publishing `thread_id` so
    // `PostThreadMessageW` from `WindowGuard::drop` can never miss early.
    let mut dummy_msg = MSG::default();
    // SAFETY: Standard Win32 idiom to force message queue creation on current thread.
    unsafe {
        let _ = PeekMessageW(&mut dummy_msg, None, 0, 0, PM_NOREMOVE);
    }
    // SAFETY: `GetCurrentThreadId` has no preconditions.
    let thread_id = unsafe { GetCurrentThreadId() };
    if let Ok(mut guard) = target.lock() {
        guard.thread_id = thread_id;
    }

    if stop_flag.load(Ordering::Acquire) {
        state.finish(Ok(CANCEL_JSON.to_string()));
        scrub_string(&mut document);
        scrub_string(&mut bridge_token);
        return;
    }

    let result = run_webview_session(
        &mut document,
        &mut bridge_token,
        zh,
        options,
        Rc::clone(&state),
        &stop_flag,
        &target,
    );

    scrub_string(&mut document);
    scrub_string(&mut bridge_token);

    match result {
        Ok(()) => state.emit_once(Ok(CANCEL_JSON.to_string())),
        Err(code) => state.emit_once(Err(code)),
    }
}

fn run_webview_session(
    document: &mut String,
    bridge_token: &mut String,
    zh: bool,
    options: OpenOptions,
    state: Rc<WindowState>,
    stop_flag: &AtomicBool,
    target: &Mutex<ShutdownTarget>,
) -> Result<(), &'static str> {
    if std::env::var_os("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER").is_some() {
        return Err(ERR_OPERATION_RESTRICTED);
    }

    let _com = ComStaGuard::init()?;
    verify_webview2_runtime_available()?;

    let user_data_dir = tempfile::Builder::new()
        .prefix("kettu-genui-wv2-")
        .tempdir()
        .map_err(|_| ERR_REQUEST_FAILED)?;

    let hwnd = create_card_window(zh)?;
    if let Ok(mut guard) = target.lock() {
        guard.hwnd = hwnd.0 as isize;
    }

    let dpi = get_window_dpi(hwnd);
    state.min_width.set(scale_px(MIN_WIDTH_PX, dpi));
    state.min_height.set(scale_px(MIN_HEIGHT_PX, dpi));

    let state_ptr = Rc::as_ptr(&state) as isize;
    // SAFETY: `state` lives on the stack of `run_webview_session` for longer than
    // `hwnd` has `GWLP_USERDATA` set; cleared back to `0` before teardown.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr);
    }

    let session_outcome = run_with_hwnd(
        hwnd,
        user_data_dir.path(),
        document,
        bridge_token,
        zh,
        options,
        Rc::clone(&state),
        stop_flag,
    )
    .and_then(|_| {
        let surface = target.lock().unwrap().surface.clone();
        let mut worker = surface.attach(hwnd);
        pump_until_exit(stop_flag, &state, &mut worker)
    });

    // Close WebView2 controller BEFORE destroying the host HWND.
    if let Some(controller) = state.controller.borrow_mut().take() {
        // SAFETY: Called on the owning STA thread before window destruction.
        unsafe {
            let _ = controller.Close();
        }
    }

    // Clear `GWLP_USERDATA` before destroying `hwnd` so `WM_DESTROY` / `WM_NCDESTROY`
    // cannot dereference `state` after it goes out of scope.
    // SAFETY: `hwnd` is owned by this STA thread.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
    }
    if let Ok(mut guard) = target.lock() {
        guard.hwnd = 0;
    }
    drain_messages_briefly();

    // Release COM before retrying temp-dir cleanup so WebView2 browser processes
    // finish unlocking files inside the isolated user data folder.
    drop(_com);
    cleanup_temp_dir(user_data_dir);

    session_outcome
}

#[allow(clippy::too_many_arguments)]
fn run_with_hwnd(
    hwnd: HWND,
    user_data_dir: &Path,
    document: &mut String,
    bridge_token: &mut String,
    zh: bool,
    options: OpenOptions,
    state: Rc<WindowState>,
    stop_flag: &AtomicBool,
) -> Result<(), &'static str> {
    if stop_flag.load(Ordering::Acquire) {
        return Ok(());
    }

    let deadline = Instant::now() + options.startup_timeout;
    let env = match create_isolated_environment(user_data_dir, zh, deadline, stop_flag, &state) {
        Ok(env) => env,
        Err(InitError::Cancelled) => return Ok(()),
        Err(InitError::Failed(code)) => return Err(code),
    };
    let controller = match create_inprivate_controller(&env, hwnd, deadline, stop_flag, &state) {
        Ok(controller) => controller,
        Err(InitError::Cancelled) => return Ok(()),
        Err(InitError::Failed(code)) => return Err(code),
    };
    *state.controller.borrow_mut() = Some(controller.clone());

    harden_controller(&controller, hwnd)?;
    crate::inline_surface::install_focus_exit(&controller, hwnd)?;
    // SAFETY: `controller` is a valid STA-bound COM pointer.
    let webview = unsafe { controller.CoreWebView2() }.map_err(|_| ERR_OPERATION_RESTRICTED)?;
    harden_settings(&webview)?;

    let initial_nav_pending = Rc::new(Cell::new(false));
    let initial_load_done = Rc::new(Cell::new(false));
    let initial_load_ok = Rc::new(Cell::new(false));
    let token_copy = std::mem::take(bridge_token);

    install_security_guards(
        &env,
        &webview,
        hwnd,
        options.show_window,
        token_copy,
        Rc::clone(&initial_nav_pending),
        Rc::clone(&initial_load_done),
        Rc::clone(&initial_load_ok),
        Rc::clone(&state),
    )?;

    // Enforce engine-level offline mode, native file-picker interception, and
    // pre-document capability lockdown BEFORE loading any HTML. Any failure
    // aborts without calling `NavigateToString`.
    match apply_engine_offline_and_file_picker_guards(&webview, deadline, stop_flag, &state) {
        Ok(()) => {}
        Err(InitError::Cancelled) => return Ok(()),
        Err(InitError::Failed(code)) => return Err(code),
    }
    match install_document_lockdown_script(&webview, deadline, stop_flag, &state) {
        Ok(()) => {}
        Err(InitError::Cancelled) => return Ok(()),
        Err(InitError::Failed(code)) => return Err(code),
    }

    // All isolation guards are now installed; perform the single trusted load.
    let doc_utf16 = to_wide_null(document);
    scrub_string(document);
    initial_nav_pending.set(true);
    // SAFETY: `doc_utf16` is NUL-terminated UTF-16 with no interior NULs.
    let nav_res = unsafe { webview.NavigateToString(PCWSTR(doc_utf16.as_ptr())) };
    drop(doc_utf16);
    if nav_res.is_err() {
        initial_nav_pending.set(false);
        return Err(ERR_REQUEST_FAILED);
    }

    // Pump until initial load finishes, user cancels, or startup times out.
    match pump_until(deadline, stop_flag, &state, || initial_load_done.get()) {
        PumpOutcome::Done => {
            if !initial_load_ok.get() {
                return Err(ERR_REQUEST_FAILED);
            }
        }
        PumpOutcome::Cancelled => return Ok(()),
        PumpOutcome::TimedOut => return Err(ERR_REQUEST_FAILED),
    }

    Ok(())
}

fn verify_webview2_runtime_available() -> Result<(), &'static str> {
    let mut version = PWSTR::null();
    // SAFETY: Passing `PCWSTR::null()` queries the system Evergreen WebView2
    // Runtime without touching the current working directory.
    let res = unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) };
    let version_str = take_pwstr(version);
    if res.is_err() || version_str.trim().is_empty() {
        return Err(ERR_AGENT_UNAVAILABLE);
    }
    Ok(())
}

enum InitError {
    Cancelled,
    Failed(&'static str),
}

fn create_isolated_environment(
    user_data_dir: &Path,
    zh: bool,
    deadline: Instant,
    stop_flag: &AtomicBool,
    state: &WindowState,
) -> Result<ICoreWebView2Environment, InitError> {
    let options = CoreWebView2EnvironmentOptions::default();
    // SAFETY: `options` is freshly constructed and exclusively owned on this thread
    // before passing into `CreateCoreWebView2EnvironmentWithOptions`.
    unsafe {
        options.set_allow_single_sign_on_using_os_primary_account(false);
        options.set_exclusive_user_data_folder_access(true);
        options.set_are_browser_extensions_enabled(false);
        options.set_is_custom_crash_reporting_enabled(true);
        options.set_enable_tracking_prevention(true);
        options.set_language(if zh {
            "zh-CN".to_string()
        } else {
            "en-US".to_string()
        });
        options.set_additional_browser_arguments(ISOLATED_BROWSER_ARGS.to_string());
    }
    let env_options: ICoreWebView2EnvironmentOptions = options.into();
    let user_data_wide = to_wide_null_os(user_data_dir.as_os_str()).map_err(InitError::Failed)?;

    let slot: Rc<RefCell<Option<Result<ICoreWebView2Environment, &'static str>>>> =
        Rc::new(RefCell::new(None));
    let slot_cb = Rc::clone(&slot);
    let handler =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |error_code, env| {
            let outcome = if error_code.is_err() {
                Err(ERR_AGENT_UNAVAILABLE)
            } else {
                env.ok_or(ERR_AGENT_UNAVAILABLE)
            };
            *slot_cb.borrow_mut() = Some(outcome);
            Ok(())
        }));

    // SAFETY: `PCWSTR::null()` selects the Evergreen runtime; `user_data_wide` is
    // NUL-terminated UTF-16 pointing to our private temp dir.
    let start_res = unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            PCWSTR(user_data_wide.as_ptr()),
            &env_options,
            &handler,
        )
    };
    if start_res.is_err() {
        return Err(InitError::Failed(ERR_AGENT_UNAVAILABLE));
    }

    match pump_until(deadline, stop_flag, state, || slot.borrow().is_some()) {
        PumpOutcome::Done => slot
            .borrow_mut()
            .take()
            .unwrap_or(Err(ERR_REQUEST_FAILED))
            .map_err(InitError::Failed),
        PumpOutcome::Cancelled => Err(InitError::Cancelled),
        PumpOutcome::TimedOut => Err(InitError::Failed(ERR_REQUEST_FAILED)),
    }
}

fn create_inprivate_controller(
    env: &ICoreWebView2Environment,
    hwnd: HWND,
    deadline: Instant,
    stop_flag: &AtomicBool,
    state: &WindowState,
) -> Result<ICoreWebView2Controller, InitError> {
    // Require `ICoreWebView2Environment10` so InPrivate mode is guaranteed.
    let env10: ICoreWebView2Environment10 = env
        .cast()
        .map_err(|_| InitError::Failed(ERR_OPERATION_RESTRICTED))?;
    // SAFETY: STA COM call on valid `env10`.
    let controller_options = unsafe { env10.CreateCoreWebView2ControllerOptions() }
        .map_err(|_| InitError::Failed(ERR_OPERATION_RESTRICTED))?;
    // SAFETY: Configure isolated InPrivate profile before creating controller.
    unsafe {
        controller_options
            .SetIsInPrivateModeEnabled(true)
            .map_err(|_| InitError::Failed(ERR_OPERATION_RESTRICTED))?;
        controller_options
            .SetProfileName(w!("kettu-genui-isolated"))
            .map_err(|_| InitError::Failed(ERR_OPERATION_RESTRICTED))?;
    }

    let slot: Rc<RefCell<Option<Result<ICoreWebView2Controller, &'static str>>>> =
        Rc::new(RefCell::new(None));
    let slot_cb = Rc::clone(&slot);
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |error_code, controller| {
            let outcome = if error_code.is_err() {
                Err(ERR_OPERATION_RESTRICTED)
            } else {
                controller.ok_or(ERR_OPERATION_RESTRICTED)
            };
            *slot_cb.borrow_mut() = Some(outcome);
            Ok(())
        },
    ));

    // SAFETY: `hwnd` is owned by this STA thread and `controller_options` has
    // InPrivate enabled.
    let start_res = unsafe {
        env10.CreateCoreWebView2ControllerWithOptions(hwnd, &controller_options, &handler)
    };
    if start_res.is_err() {
        return Err(InitError::Failed(ERR_OPERATION_RESTRICTED));
    }

    match pump_until(deadline, stop_flag, state, || slot.borrow().is_some()) {
        PumpOutcome::Done => slot
            .borrow_mut()
            .take()
            .unwrap_or(Err(ERR_REQUEST_FAILED))
            .map_err(InitError::Failed),
        PumpOutcome::Cancelled => Err(InitError::Cancelled),
        PumpOutcome::TimedOut => Err(InitError::Failed(ERR_REQUEST_FAILED)),
    }
}

fn harden_controller(controller: &ICoreWebView2Controller, hwnd: HWND) -> Result<(), &'static str> {
    // Require `ICoreWebView2Controller4` to disable external drag-and-drop.
    let controller4: ICoreWebView2Controller4 =
        controller.cast().map_err(|_| ERR_OPERATION_RESTRICTED)?;
    let mut rect = RECT::default();
    // SAFETY: `hwnd` and `controller` are live on this STA thread.
    unsafe {
        controller4
            .SetAllowExternalDrop(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        if GetClientRect(hwnd, &mut rect).is_ok() {
            let _ = controller.SetBounds(rect);
        }
        controller
            .SetIsVisible(true)
            .map_err(|_| ERR_REQUEST_FAILED)?;
    }
    Ok(())
}

fn harden_settings(webview: &ICoreWebView2) -> Result<(), &'static str> {
    // SAFETY: All COM calls execute on the owning STA thread before content loads.
    unsafe {
        let settings = webview.Settings().map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetIsScriptEnabled(true)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetIsWebMessageEnabled(true)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetAreDefaultScriptDialogsEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetIsStatusBarEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetAreDevToolsEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetAreDefaultContextMenusEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetAreHostObjectsAllowed(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetIsZoomControlEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetIsBuiltInErrorPageEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;

        let settings3: ICoreWebView2Settings3 =
            settings.cast().map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings3
            .SetAreBrowserAcceleratorKeysEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;

        let settings4: ICoreWebView2Settings4 =
            settings.cast().map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings4
            .SetIsPasswordAutosaveEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings4
            .SetIsGeneralAutofillEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;

        if let Ok(settings5) = settings.cast::<ICoreWebView2Settings5>() {
            let _ = settings5.SetIsPinchZoomEnabled(false);
        }
        if let Ok(settings6) = settings.cast::<ICoreWebView2Settings6>() {
            let _ = settings6.SetIsSwipeNavigationEnabled(false);
        }
        if let Ok(settings8) = settings.cast::<ICoreWebView2Settings8>() {
            let _ = settings8.SetIsReputationCheckingRequired(false);
        }
    }
    Ok(())
}

/// Applies in-process Chromium engine constraints via WebView2's COM CDP bridge
/// (no remote debugging port, DevTools UI stays disabled):
/// - `Page.setInterceptFileChooserDialog(enabled=true)` suppresses all native OS
///   file-picker dialogs across main and child frames.
/// - `Network.emulateNetworkConditions(offline=true)` forces the isolated
///   WebView2 network stack offline while keeping `about:`, `data:`, and `blob:`.
fn apply_engine_offline_and_file_picker_guards(
    webview: &ICoreWebView2,
    deadline: Instant,
    stop_flag: &AtomicBool,
    state: &WindowState,
) -> Result<(), InitError> {
    call_devtools_method(
        webview,
        w!("Page.enable"),
        w!("{}"),
        deadline,
        stop_flag,
        state,
    )?;
    call_devtools_method(
        webview,
        w!("Page.setInterceptFileChooserDialog"),
        w!("{\"enabled\":true}"),
        deadline,
        stop_flag,
        state,
    )?;
    call_devtools_method(
        webview,
        w!("Network.enable"),
        w!("{}"),
        deadline,
        stop_flag,
        state,
    )?;
    call_devtools_method(
        webview,
        w!("Network.emulateNetworkConditions"),
        w!("{\"offline\":true,\"latency\":0,\"downloadThroughput\":0,\"uploadThroughput\":0}"),
        deadline,
        stop_flag,
        state,
    )?;
    Ok(())
}

fn call_devtools_method(
    webview: &ICoreWebView2,
    method_name: PCWSTR,
    params_json: PCWSTR,
    deadline: Instant,
    stop_flag: &AtomicBool,
    state: &WindowState,
) -> Result<(), InitError> {
    let slot: Rc<RefCell<Option<Result<(), &'static str>>>> = Rc::new(RefCell::new(None));
    let slot_cb = Rc::clone(&slot);
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
        move |error_code, _result_json| {
            let outcome = if error_code.is_ok() {
                Ok(())
            } else {
                Err(ERR_OPERATION_RESTRICTED)
            };
            *slot_cb.borrow_mut() = Some(outcome);
            Ok(())
        },
    ));

    // SAFETY: In-process COM call on STA-owned `webview`; does not open a debug
    // port or enable user-facing DevTools UI.
    let start_res =
        unsafe { webview.CallDevToolsProtocolMethod(method_name, params_json, &handler) };
    if start_res.is_err() {
        return Err(InitError::Failed(ERR_OPERATION_RESTRICTED));
    }

    match pump_until(deadline, stop_flag, state, || slot.borrow().is_some()) {
        PumpOutcome::Done => slot
            .borrow_mut()
            .take()
            .unwrap_or(Err(ERR_OPERATION_RESTRICTED))
            .map_err(InitError::Failed),
        PumpOutcome::Cancelled => Err(InitError::Cancelled),
        PumpOutcome::TimedOut => Err(InitError::Failed(ERR_OPERATION_RESTRICTED)),
    }
}

fn install_document_lockdown_script(
    webview: &ICoreWebView2,
    deadline: Instant,
    stop_flag: &AtomicBool,
    state: &WindowState,
) -> Result<(), InitError> {
    let script_wide = to_wide_null(OFFLINE_LOCKDOWN_SCRIPT);
    let slot: Rc<RefCell<Option<Result<(), &'static str>>>> = Rc::new(RefCell::new(None));
    let slot_cb = Rc::clone(&slot);
    let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
        move |error_code, _script_id| {
            let outcome = if error_code.is_ok() {
                Ok(())
            } else {
                Err(ERR_OPERATION_RESTRICTED)
            };
            *slot_cb.borrow_mut() = Some(outcome);
            Ok(())
        },
    ));

    // SAFETY: `script_wide` is NUL-terminated UTF-16 registered before any
    // document loads so it executes first in main and sandboxed child frames.
    let start_res = unsafe {
        webview.AddScriptToExecuteOnDocumentCreated(PCWSTR(script_wide.as_ptr()), &handler)
    };
    if start_res.is_err() {
        return Err(InitError::Failed(ERR_OPERATION_RESTRICTED));
    }

    match pump_until(deadline, stop_flag, state, || slot.borrow().is_some()) {
        PumpOutcome::Done => slot
            .borrow_mut()
            .take()
            .unwrap_or(Err(ERR_OPERATION_RESTRICTED))
            .map_err(InitError::Failed),
        PumpOutcome::Cancelled => Err(InitError::Cancelled),
        PumpOutcome::TimedOut => Err(InitError::Failed(ERR_OPERATION_RESTRICTED)),
    }
}

#[allow(clippy::too_many_arguments)]
fn install_security_guards(
    env: &ICoreWebView2Environment,
    webview: &ICoreWebView2,
    hwnd: HWND,
    show_window: bool,
    expected_token: String,
    initial_nav_pending: Rc<Cell<bool>>,
    initial_load_done: Rc<Cell<bool>>,
    initial_load_ok: Rc<Cell<bool>>,
    state: Rc<WindowState>,
) -> Result<(), &'static str> {
    let mut event_token = 0i64;

    // 1. Top-level navigation: allow ONLY the single initial NavigateToString call.
    let nav_pending_for_start = Rc::clone(&initial_nav_pending);
    let nav_start_handler = NavigationStartingEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            let mut uri_raw = PWSTR::null();
            let mut is_user = BOOL(0);
            let mut is_redirect = BOOL(0);
            // SAFETY: Valid COM event args inside WebView2 STA callback.
            unsafe {
                let _ = args.Uri(&mut uri_raw);
                let _ = args.IsUserInitiated(&mut is_user);
                let _ = args.IsRedirected(&mut is_redirect);
            }
            let uri = take_pwstr(uri_raw);
            // WebView2 may mark a host Navigate call as user initiated. Only the
            // exact target armed by the host can consume this one-shot permit.
            let pending = nav_pending_for_start.replace(false);
            let host_request = pending && uri.eq_ignore_ascii_case("about:blank");
            let allow = protocol::is_allowed_initial_top_navigation(
                &uri,
                pending,
                is_user.as_bool() && !host_request,
                is_redirect.as_bool(),
            );
            if !allow {
                // SAFETY: Cancel disallowed top-level navigation.
                unsafe {
                    let _ = args.SetCancel(true);
                }
            }
        }
        Ok(())
    }));
    // SAFETY: Registering COM event handler on STA-owned `webview`.
    unsafe { webview.add_NavigationStarting(&nav_start_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    // 2. NavigationCompleted: reveal production window only after initial load succeeds.
    let nav_pending_for_done = Rc::clone(&initial_nav_pending);
    let load_done_cb = Rc::clone(&initial_load_done);
    let load_ok_cb = Rc::clone(&initial_load_ok);
    let state_for_done = Rc::clone(&state);
    let nav_done_handler = NavigationCompletedEventHandler::create(Box::new(move |_wv, args| {
        nav_pending_for_done.set(false);
        if !load_done_cb.get() {
            let mut is_success = BOOL(0);
            if let Some(args) = args {
                // SAFETY: Valid COM event args.
                unsafe {
                    let _ = args.IsSuccess(&mut is_success);
                }
            }
            load_ok_cb.set(is_success.as_bool());
            load_done_cb.set(true);
            if is_success.as_bool() && show_window {
                state_for_done.resize_controller(hwnd);
                // SAFETY: `hwnd` is owned by this STA thread and content is hardened.
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
                    let _ = SetForegroundWindow(hwnd);
                }
            }
        }
        Ok(())
    }));
    // SAFETY: Registering COM event handler on STA-owned `webview`.
    unsafe { webview.add_NavigationCompleted(&nav_done_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    // 3. Subframe navigation (outer guard): allow ONLY `about:srcdoc` / `about:blank`.
    let frame_nav_handler = NavigationStartingEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            let mut uri_raw = PWSTR::null();
            let mut is_redirect = BOOL(0);
            // SAFETY: Valid COM event args.
            unsafe {
                let _ = args.Uri(&mut uri_raw);
                let _ = args.IsRedirected(&mut is_redirect);
            }
            let uri = take_pwstr(uri_raw);
            if !protocol::is_allowed_subframe_navigation(&uri, is_redirect.as_bool()) {
                // SAFETY: Cancel disallowed subframe navigation.
                unsafe {
                    let _ = args.SetCancel(true);
                }
            }
        }
        Ok(())
    }));
    // SAFETY: Registering COM event handler on STA-owned `webview`.
    unsafe { webview.add_FrameNavigationStarting(&frame_nav_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    // 4. Per-frame hardening (ICoreWebView2_4) and download blocking.
    let webview4: ICoreWebView2_4 = webview.cast().map_err(|_| ERR_OPERATION_RESTRICTED)?;
    let frame_created_handler = FrameCreatedEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            // SAFETY: Valid COM event args.
            if let Ok(frame) = unsafe { args.Frame() } {
                harden_frame(&frame);
            }
        }
        Ok(())
    }));
    // SAFETY: Registering COM event handler on STA-owned `webview4`.
    unsafe { webview4.add_FrameCreated(&frame_created_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let download_handler = DownloadStartingEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            // SAFETY: Unconditionally cancel and hide all downloads.
            unsafe {
                let _ = args.SetCancel(true);
                let _ = args.SetHandled(true);
            }
        }
        Ok(())
    }));
    // SAFETY: Registering COM event handler on STA-owned `webview4`.
    unsafe { webview4.add_DownloadStarting(&download_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    // 5. Block all popups / `window.open` / `_blank`.
    let new_window_handler = NewWindowRequestedEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            // SAFETY: Mark handled without creating a new window to block popups.
            unsafe {
                let _ = args.SetHandled(true);
            }
        }
        Ok(())
    }));
    // SAFETY: Registering COM event handler on STA-owned `webview`.
    unsafe { webview.add_NewWindowRequested(&new_window_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    // 6. Suppress all script dialogs (`alert` / `confirm` / `prompt`).
    let dialog_handler =
        ScriptDialogOpeningEventHandler::create(Box::new(move |_wv, _args| Ok(())));
    // SAFETY: Registering COM event handler on STA-owned `webview`.
    unsafe { webview.add_ScriptDialogOpening(&dialog_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    // 7. Deny all permissions (camera, mic, geolocation, clipboard, notifications, etc.).
    let perm_handler = PermissionRequestedEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            // SAFETY: Unconditionally deny all permission requests.
            unsafe {
                let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                if let Ok(args2) = args.cast::<ICoreWebView2PermissionRequestedEventArgs2>() {
                    let _ = args2.SetHandled(true);
                }
            }
        }
        Ok(())
    }));
    // SAFETY: Registering COM event handler on STA-owned `webview`.
    unsafe { webview.add_PermissionRequested(&perm_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    // 8. Block all external URI schemes (`mailto:`, `ms-*`, custom protocols).
    let webview18: ICoreWebView2_18 = webview.cast().map_err(|_| ERR_OPERATION_RESTRICTED)?;
    let ext_scheme_handler =
        LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_wv, args| {
            if let Some(args) = args {
                // SAFETY: Unconditionally cancel external protocol launches.
                unsafe {
                    let _ = args.SetCancel(true);
                }
            }
            Ok(())
        }));
    // SAFETY: Registering COM event handler on STA-owned `webview18`.
    unsafe { webview18.add_LaunchingExternalUriScheme(&ext_scheme_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    // 9. Offline WebResourceRequested firewall: reject all external/network/file requests.
    if let Ok(webview22) = webview.cast::<ICoreWebView2_22>() {
        // SAFETY: Intercept every resource kind from both document and worker sources.
        unsafe {
            webview22
                .AddWebResourceRequestedFilterWithRequestSourceKinds(
                    w!("*"),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
                )
                .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        }
    } else {
        // SAFETY: Fallback filter for runtimes prior to ICoreWebView2_22.
        unsafe {
            webview
                .AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)
                .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        }
    }
    let env_for_res = env.clone();
    let web_res_handler = WebResourceRequestedEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
            let mut uri_raw = PWSTR::null();
            // SAFETY: Valid COM event args inside WebView2 STA callback.
            unsafe {
                let _ = args.ResourceContext(&mut context);
                if let Ok(req) = args.Request() {
                    let _ = req.Uri(&mut uri_raw);
                }
            }
            let uri = take_pwstr(uri_raw);
            let kind = map_resource_context(context);
            if !protocol::is_allowed_web_resource(&uri, kind) {
                // SAFETY: Synthetic 403 empty response blocks network/file egress.
                unsafe {
                    if let Ok(resp) = env_for_res.CreateWebResourceResponse(
                        None,
                        403,
                        w!("Forbidden"),
                        w!("Content-Type: text/plain\r\nCache-Control: no-store"),
                    ) {
                        let _ = args.SetResponse(&resp);
                    }
                }
            }
        }
        Ok(())
    }));
    // SAFETY: Registering COM event handler on STA-owned `webview`.
    unsafe { webview.add_WebResourceRequested(&web_res_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    // 10. Additional defense-in-depth guards on optional newer interfaces.
    if let Ok(webview5) = webview.cast::<ICoreWebView2_5>() {
        let cert_handler =
            ClientCertificateRequestedEventHandler::create(Box::new(move |_wv, args| {
                if let Some(args) = args {
                    // SAFETY: Deny client certificates.
                    unsafe {
                        let _ = args.SetCancel(true);
                        let _ = args.SetHandled(true);
                    }
                }
                Ok(())
            }));
        // SAFETY: STA COM registration.
        let _ = unsafe { webview5.add_ClientCertificateRequested(&cert_handler, &mut event_token) };
    }
    if let Ok(webview10) = webview.cast::<ICoreWebView2_10>() {
        let auth_handler =
            BasicAuthenticationRequestedEventHandler::create(Box::new(move |_wv, args| {
                if let Some(args) = args {
                    // SAFETY: Cancel any HTTP basic auth prompt.
                    unsafe {
                        let _ = args.SetCancel(true);
                    }
                }
                Ok(())
            }));
        // SAFETY: STA COM registration.
        let _ =
            unsafe { webview10.add_BasicAuthenticationRequested(&auth_handler, &mut event_token) };
    }
    if let Ok(webview11) = webview.cast::<ICoreWebView2_11>() {
        let ctx_handler = ContextMenuRequestedEventHandler::create(Box::new(move |_wv, args| {
            if let Some(args) = args {
                // SAFETY: Suppress context menu as backup to Settings flag.
                unsafe {
                    let _ = args.SetHandled(true);
                }
            }
            Ok(())
        }));
        // SAFETY: STA COM registration.
        let _ = unsafe { webview11.add_ContextMenuRequested(&ctx_handler, &mut event_token) };
    }
    if let Ok(webview24) = webview.cast::<ICoreWebView2_24>() {
        let notif_handler = NotificationReceivedEventHandler::create(Box::new(move |_wv, args| {
            if let Some(args) = args {
                // SAFETY: Suppress web notifications.
                unsafe {
                    let _ = args.SetHandled(true);
                }
            }
            Ok(())
        }));
        // SAFETY: STA COM registration.
        let _ = unsafe { webview24.add_NotificationReceived(&notif_handler, &mut event_token) };
    }
    if let Ok(webview25) = webview.cast::<ICoreWebView2_25>() {
        let save_as_handler = SaveAsUIShowingEventHandler::create(Box::new(move |_wv, args| {
            if let Some(args) = args {
                // SAFETY: Block Save As UI.
                unsafe {
                    let _ = args.SetCancel(true);
                }
            }
            Ok(())
        }));
        // SAFETY: STA COM registration.
        let _ = unsafe { webview25.add_SaveAsUIShowing(&save_as_handler, &mut event_token) };
    }
    if let Ok(webview27) = webview.cast::<ICoreWebView2_27>() {
        let capture_handler =
            ScreenCaptureStartingEventHandler::create(Box::new(move |_wv, args| {
                if let Some(args) = args {
                    // SAFETY: Block screen capture from web content.
                    unsafe {
                        let _ = args.SetCancel(true);
                        let _ = args.SetHandled(true);
                    }
                }
                Ok(())
            }));
        // SAFETY: STA COM registration.
        let _ = unsafe { webview27.add_ScreenCaptureStarting(&capture_handler, &mut event_token) };
    }

    // 11. Window close and process crash lifecycle events.
    let state_for_close = Rc::clone(&state);
    let close_handler = WindowCloseRequestedEventHandler::create(Box::new(move |_wv, _args| {
        state_for_close.finish(Ok(CANCEL_JSON.to_string()));
        Ok(())
    }));
    // SAFETY: Registering COM event handler on STA-owned `webview`.
    unsafe { webview.add_WindowCloseRequested(&close_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let state_for_fail = Rc::clone(&state);
    let process_failed_handler = ProcessFailedEventHandler::create(Box::new(move |_wv, _args| {
        state_for_fail.finish(Err(ERR_REQUEST_FAILED));
        Ok(())
    }));
    // SAFETY: Registering COM event handler on STA-owned `webview`.
    unsafe { webview.add_ProcessFailed(&process_failed_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    // 12. Top-level WebMessageReceived: strictly validate source, token, shape, size.
    let state_for_msg = Rc::clone(&state);
    let msg_handler = WebMessageReceivedEventHandler::create(Box::new(move |sender, args| {
        if state_for_msg.should_exit.get() {
            return Ok(());
        }
        let Some(args) = args else {
            state_for_msg.finish(Err(ERR_REQUEST_FAILED));
            return Ok(());
        };
        let mut msg_source_raw = PWSTR::null();
        let mut wv_source_raw = PWSTR::null();
        let mut msg_str_raw = PWSTR::null();

        // SAFETY: Valid COM event args inside WebView2 STA callback.
        let (msg_source_res, str_res) = unsafe {
            let s_res = args.Source(&mut msg_source_raw);
            if let Some(wv) = sender.as_ref() {
                let _ = wv.Source(&mut wv_source_raw);
            }
            let m_res = args.TryGetWebMessageAsString(&mut msg_str_raw);
            (s_res, m_res)
        };
        let msg_source = take_pwstr(msg_source_raw);
        let wv_source = take_pwstr(wv_source_raw);
        let raw_message = take_pwstr(msg_str_raw);

        if msg_source_res.is_err() || str_res.is_err() {
            state_for_msg.finish(Err(ERR_REQUEST_FAILED));
            return Ok(());
        }

        let outcome =
            protocol::parse_web_message(&msg_source, &wv_source, &raw_message, &expected_token);
        if let Ok(message) = &outcome
            && super::resize_height(message).is_some()
        {
            // Keep one slot available for the terminal result even during a resize storm.
            if let Some(tx) = state_for_msg.emitter.borrow().as_ref()
                && tx.is_empty()
            {
                let _ = tx.try_send(outcome);
            }
        } else {
            state_for_msg.finish(outcome);
        }
        Ok(())
    }));
    // SAFETY: Registering COM event handler on STA-owned `webview`.
    unsafe { webview.add_WebMessageReceived(&msg_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    Ok(())
}

fn harden_frame(frame: &ICoreWebView2Frame) {
    let mut token = 0i64;
    if let Ok(frame2) = frame.cast::<ICoreWebView2Frame2>() {
        let nav_handler = FrameNavigationStartingEventHandler::create(Box::new(move |_f, args| {
            if let Some(args) = args {
                let mut uri_raw = PWSTR::null();
                let mut is_redirect = BOOL(0);
                // SAFETY: Valid COM event args inside STA callback.
                unsafe {
                    let _ = args.Uri(&mut uri_raw);
                    let _ = args.IsRedirected(&mut is_redirect);
                }
                let uri = take_pwstr(uri_raw);
                if !protocol::is_allowed_subframe_navigation(&uri, is_redirect.as_bool()) {
                    // SAFETY: Cancel disallowed child frame navigation.
                    unsafe {
                        let _ = args.SetCancel(true);
                    }
                }
            }
            Ok(())
        }));
        // SAFETY: STA COM registration.
        let _ = unsafe { frame2.add_NavigationStarting(&nav_handler, &mut token) };
    }

    if let Ok(frame3) = frame.cast::<ICoreWebView2Frame3>() {
        let perm_handler =
            FramePermissionRequestedEventHandler::create(Box::new(move |_f, args| {
                if let Some(args) = args {
                    // SAFETY: Deny all permissions inside child frames.
                    unsafe {
                        let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                        let _ = args.SetHandled(true);
                    }
                }
                Ok(())
            }));
        // SAFETY: STA COM registration.
        let _ = unsafe { frame3.add_PermissionRequested(&perm_handler, &mut token) };
    }

    if let Ok(frame6) = frame.cast::<ICoreWebView2Frame6>() {
        let capture_handler =
            FrameScreenCaptureStartingEventHandler::create(Box::new(move |_f, args| {
                if let Some(args) = args {
                    // SAFETY: Block screen capture inside child frames.
                    unsafe {
                        let _ = args.SetCancel(true);
                        let _ = args.SetHandled(true);
                    }
                }
                Ok(())
            }));
        // SAFETY: STA COM registration.
        let _ = unsafe { frame6.add_ScreenCaptureStarting(&capture_handler, &mut token) };
    }

    if let Ok(frame7) = frame.cast::<ICoreWebView2Frame7>() {
        let nested_handler =
            FrameChildFrameCreatedEventHandler::create(Box::new(move |_f, args| {
                if let Some(args) = args {
                    // SAFETY: Valid COM event args.
                    if let Ok(child) = unsafe { args.Frame() } {
                        harden_frame(&child);
                    }
                }
                Ok(())
            }));
        // SAFETY: STA COM registration.
        let _ = unsafe { frame7.add_FrameCreated(&nested_handler, &mut token) };
    }
}

fn map_resource_context(context: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> WebResourceKind {
    if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
        WebResourceKind::Document
    } else if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE {
        WebResourceKind::Image
    } else if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT {
        WebResourceKind::Font
    } else {
        WebResourceKind::Other
    }
}

enum PumpOutcome {
    Done,
    Cancelled,
    TimedOut,
}

fn pump_until(
    deadline: Instant,
    stop_flag: &AtomicBool,
    state: &WindowState,
    is_done: impl Fn() -> bool,
) -> PumpOutcome {
    loop {
        if drain_pending_messages(stop_flag, state) {
            return PumpOutcome::Cancelled;
        }
        if is_done() {
            return PumpOutcome::Done;
        }
        if state.should_exit.get() || stop_flag.load(Ordering::Acquire) {
            return PumpOutcome::Cancelled;
        }
        let now = Instant::now();
        if now >= deadline {
            return PumpOutcome::TimedOut;
        }
        let wait_ms = (deadline - now).as_millis().min(250) as u32;
        // SAFETY: Waits on this thread's Win32 message queue only.
        unsafe {
            let _ = MsgWaitForMultipleObjects(None, false, wait_ms, QS_ALLINPUT);
        }
    }
}

fn pump_until_exit(
    stop_flag: &AtomicBool,
    state: &WindowState,
    worker: &mut crate::inline_surface::Worker,
) -> Result<(), &'static str> {
    loop {
        if drain_pending_messages(stop_flag, state) {
            break;
        }
        if state.should_exit.get() || stop_flag.load(Ordering::Acquire) {
            break;
        }
        worker.sync(state.controller.borrow().as_ref())?;
        // SAFETY: Waits on this thread's Win32 message queue with bounded timeout.
        unsafe {
            let _ = MsgWaitForMultipleObjects(None, false, 250, QS_ALLINPUT);
        }
    }
    Ok(())
}

/// Returns `true` if cancellation/exit was requested while draining messages.
fn drain_pending_messages(stop_flag: &AtomicBool, state: &WindowState) -> bool {
    let mut msg = MSG::default();
    loop {
        // SAFETY: Pumps messages exclusively for the current STA thread.
        let has_msg = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() };
        if !has_msg {
            return state.should_exit.get() || stop_flag.load(Ordering::Acquire);
        }
        if msg.message == WM_QUIT || msg.message == WM_CLOSE_REQUESTED {
            state.should_exit.set(true);
            return true;
        }
        // SAFETY: Standard Win32 message dispatch on this STA thread.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if state.should_exit.get() || stop_flag.load(Ordering::Acquire) {
            return true;
        }
    }
}

fn drain_messages_briefly() {
    let mut msg = MSG::default();
    for _ in 0..32 {
        // SAFETY: Non-blocking drain during teardown on the STA thread.
        let has_msg = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() };
        if !has_msg {
            break;
        }
        if msg.message == WM_QUIT {
            break;
        }
        // SAFETY: Dispatch remaining cleanup messages (`WM_DESTROY` / `WM_NCDESTROY`).
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn ensure_window_class_registered() -> Result<HINSTANCE, &'static str> {
    static CLASS_INIT: OnceLock<Result<isize, &'static str>> = OnceLock::new();
    let raw = *CLASS_INIT.get_or_init(|| {
        // SAFETY: `GetModuleHandleW(None)` retrieves the current executable handle.
        let module = unsafe { GetModuleHandleW(None) }.map_err(|_| ERR_REQUEST_FAILED)?;
        let hinstance = HINSTANCE(module.0);
        // SAFETY: Loading standard system arrow cursor.
        let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: hinstance,
            hCursor: cursor,
            hbrBackground: HBRUSH((COLOR_WINDOW.0 as usize + 1) as *mut core::ffi::c_void),
            lpszClassName: WINDOW_CLASS_NAME,
            ..Default::default()
        };
        // SAFETY: `wc` is fully initialized with a static class name and `window_proc`.
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            return Err(ERR_REQUEST_FAILED);
        }
        Ok(hinstance.0 as isize)
    });
    raw.map(|ptr| HINSTANCE(ptr as *mut core::ffi::c_void))
}

fn create_card_window(zh: bool) -> Result<HWND, &'static str> {
    let hinstance = ensure_window_class_registered()?;
    let title = to_wide_null(if zh { TITLE_ZH } else { TITLE_EN });
    // Always create hidden (no `WS_VISIBLE`); production shows only after all
    // WebView2 isolation guards are active and the initial document loads.
    // SAFETY: Valid registered class, NUL-terminated UTF-16 title, no parent.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WINDOW_CLASS_NAME,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            DEFAULT_WIDTH_PX,
            DEFAULT_HEIGHT_PX,
            None,
            None,
            Some(hinstance),
            None,
        )
    }
    .map_err(|_| ERR_REQUEST_FAILED)?;

    let dpi = get_window_dpi(hwnd);
    if dpi != 96 {
        let scaled_w = scale_px(DEFAULT_WIDTH_PX, dpi);
        let scaled_h = scale_px(DEFAULT_HEIGHT_PX, dpi);
        // SAFETY: Resize hidden window for monitor DPI before WebView2 attaches.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                hwnd,
                None,
                0,
                0,
                scaled_w,
                scaled_h,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
            );
        }
    }

    Ok(hwnd)
}

fn get_window_dpi(hwnd: HWND) -> u32 {
    // SAFETY: `hwnd` is a valid top-level window handle.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 96 } else { dpi }
}

fn scale_px(px: i32, dpi: u32) -> i32 {
    ((i64::from(px) * i64::from(dpi) + 48) / 96) as i32
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` is either `0` or a valid `*const WindowState` owned
    // by the live STA thread stack frame (`run_webview_session`).
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowState;

    match msg {
        WM_SIZE => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                state.resize_controller(hwnd);
            }
            LRESULT(0)
        }
        WM_GETMINMAXINFO
            if unsafe { windows::Win32::UI::WindowsAndMessaging::GetParent(hwnd) }.is_err() =>
        {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                // SAFETY: Win32 guarantees `lparam` points to a valid `MINMAXINFO`.
                if let Some(mmi) = unsafe { (lparam.0 as *mut MINMAXINFO).as_mut() } {
                    mmi.ptMinTrackSize.x = state.min_width.get();
                    mmi.ptMinTrackSize.y = state.min_height.get();
                }
                return LRESULT(0);
            }
            // SAFETY: Default window procedure fallback.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                state.finish(Ok(CANCEL_JSON.to_string()));
                return LRESULT(0);
            }
            // SAFETY: Default window procedure fallback.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE_REQUESTED => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                state.should_exit.set(true);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                state.finish(Ok(CANCEL_JSON.to_string()));
            }
            LRESULT(0)
        }
        _ => {
            // SAFETY: Delegate unhandled messages to `DefWindowProcW`.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

fn cleanup_temp_dir(temp_dir: TempDir) {
    let path = temp_dir.keep();
    for attempt in 0..30 {
        match fs::remove_dir_all(&path) {
            Ok(()) => return,
            Err(_) if !path.exists() => return,
            Err(_) if attempt + 1 < 30 => thread::sleep(Duration::from_millis(50)),
            Err(_) => return,
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn to_wide_null_os(s: &std::ffi::OsStr) -> Result<Vec<u16>, &'static str> {
    use std::os::windows::ffi::OsStrExt as _;
    let mut wide: Vec<u16> = s.encode_wide().collect();
    if wide.contains(&0) {
        return Err(ERR_REQUEST_FAILED);
    }
    wide.push(0);
    Ok(wide)
}

fn scrub_string(s: &mut String) {
    // SAFETY: Overwriting UTF-8 bytes with ASCII zeros keeps `String` valid UTF-8.
    unsafe {
        for byte in s.as_bytes_mut() {
            *byte = 0;
        }
    }
    s.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_TOKEN: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

    fn recv_with_timeout(
        rx: &EventRx,
        timeout: Duration,
    ) -> Result<Result<String, &'static str>, &'static str> {
        let deadline = Instant::now() + timeout;
        loop {
            match rx.try_recv() {
                Ok(val) => return Ok(val),
                Err(async_channel::TryRecvError::Closed) => return Err("channel_closed"),
                Err(async_channel::TryRecvError::Empty) => {
                    if Instant::now() >= deadline {
                        return Err("recv_timeout");
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    fn assert_channel_closed_bounded(rx: &EventRx, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            match rx.try_recv() {
                Ok(_) => panic!("receiver must not emit more than one terminal event"),
                Err(async_channel::TryRecvError::Closed) => return,
                Err(async_channel::TryRecvError::Empty) => {
                    assert!(
                        Instant::now() < deadline,
                        "receiver did not close after terminal event"
                    );
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    #[test]
    fn guard_debug_redacts_sensitive_content() {
        let guard = WindowGuard {
            stop_flag: Arc::new(AtomicBool::new(false)),
            target: Arc::new(Mutex::new(ShutdownTarget::default())),
            closed: Arc::new((Mutex::new(false), Condvar::new())),
        };
        let rendered = format!("{guard:?}");
        assert!(rendered.contains("WindowGuard"));
        assert!(!rendered.contains(TEST_TOKEN));
    }

    #[test]
    fn open_rejects_invalid_inputs_synchronously() {
        assert_eq!(
            open(String::new(), TEST_TOKEN.to_string(), false).unwrap_err(),
            ERR_REQUEST_FAILED
        );
        assert_eq!(
            open("<html></html>".to_string(), "short".to_string(), true).unwrap_err(),
            ERR_REQUEST_FAILED
        );
    }

    /// Opt-in Windows native test exercising a real hidden WebView2 window with
    /// a static offline parent shell + `sandbox="allow-scripts"` `srcdoc` iframe.
    /// Verifies WebRTC / raw network / file picker lockdown, offline Canvas/SVG/
    /// Blob preservation, bounded wait, single terminal event, and auto-close.
    ///
    /// Run explicitly when Evergreen WebView2 Runtime is installed:
    /// `cargo test --locked review_live::html_window::win::tests::hidden_webview2_roundtrip -- --ignored`
    #[test]
    #[ignore = "requires Windows Evergreen WebView2 Runtime"]
    fn hidden_webview2_roundtrip_and_auto_close() {
        let child_srcdoc = r#"<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; img-src data: blob:; connect-src 'none'"></head><body><canvas id="c" width="16" height="16"></canvas><input id="f" type="file"><script>
        (function () {
          var c = document.getElementById('c');
          var ctx = c.getContext('2d');
          ctx.fillStyle = '#2f8f83';
          ctx.fillRect(0, 0, 16, 16);
          var canvasOk = c.toDataURL('image/png').indexOf('data:image/png') === 0;
          var blobUrl = URL.createObjectURL(new Blob(['<svg xmlns="http://www.w3.org/2000/svg"/>'], { type: 'image/svg+xml' }));
          var blobOk = typeof blobUrl === 'string' && blobUrl.indexOf('blob:') === 0;
          URL.revokeObjectURL(blobUrl);
          var pickerBlocked = false;
          try {
            document.getElementById('f').showPicker();
          } catch (e) {
            pickerBlocked = Boolean(e && e.name === 'NotAllowedError');
          }
          window.parent.postMessage({
            channel: 'test-child',
            value: 42,
            rtcDisabled: typeof window.RTCPeerConnection === 'undefined',
            wsDisabled: typeof window.WebSocket === 'undefined',
            fsDisabled: typeof window.showOpenFilePicker === 'undefined',
            beaconDisabled: typeof navigator.sendBeacon === 'undefined',
            pickerBlocked: pickerBlocked,
            canvasOk: canvasOk,
            blobOk: blobOk
          }, '*');
        })();
        </script></body></html>"#;
        let escaped_srcdoc = child_srcdoc
            .replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let parent_doc = format!(
            r#"<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; frame-src 'self' about:"></head><body><iframe id="card" sandbox="allow-scripts" srcdoc="{escaped_srcdoc}"></iframe><script>
            window.addEventListener('message', function(ev) {{
              var frame = document.getElementById('card');
              if (!frame || ev.source !== frame.contentWindow) return;
              if (!ev.data || ev.data.channel !== 'test-child') return;
              window.chrome.webview.postMessage(JSON.stringify({{
                token: "{TEST_TOKEN}",
                data: {{
                  kind: "submit",
                  action: "confirm",
                  state: {{
                    answer: ev.data.value,
                    rtcDisabled: ev.data.rtcDisabled,
                    wsDisabled: ev.data.wsDisabled,
                    fsDisabled: ev.data.fsDisabled,
                    beaconDisabled: ev.data.beaconDisabled,
                    pickerBlocked: ev.data.pickerBlocked,
                    canvasOk: ev.data.canvasOk,
                    blobOk: ev.data.blobOk
                  }}
                }}
              }}));
            }});
            </script></body></html>"#
        );

        let (guard, rx) = open_with_options(
            parent_doc,
            TEST_TOKEN.to_string(),
            false,
            OpenOptions {
                show_window: false,
                startup_timeout: Duration::from_secs(20),
            },
        )
        .expect("hidden WebView2 window should start");

        let outcome = recv_with_timeout(&rx, Duration::from_secs(15))
            .expect("receiver should receive one terminal event within timeout")
            .expect("synthetic parent+iframe roundtrip should succeed");
        let parsed: serde_json::Value = serde_json::from_str(&outcome).expect("valid JSON result");
        assert_eq!(parsed["kind"], "submit");
        assert_eq!(parsed["action"], "confirm");
        assert_eq!(parsed["state"]["answer"], 42);
        assert_eq!(parsed["state"]["rtcDisabled"], true);
        assert_eq!(parsed["state"]["wsDisabled"], true);
        assert_eq!(parsed["state"]["fsDisabled"], true);
        assert_eq!(parsed["state"]["beaconDisabled"], true);
        assert_eq!(parsed["state"]["pickerBlocked"], true);
        assert_eq!(parsed["state"]["canvasOk"], true);
        assert_eq!(parsed["state"]["blobOk"], true);

        // Channel must emit at most one terminal event and close.
        assert_channel_closed_bounded(&rx, Duration::from_secs(5));

        // Worker thread must finish teardown and clean up promptly.
        assert!(
            guard.wait_closed(Duration::from_secs(10)),
            "WebView2 worker thread should exit after terminal event"
        );
    }

    /// Opt-in Windows native test verifying that dropping `WindowGuard`
    /// reliably stops the hidden WebView2 window and worker thread.
    #[test]
    #[ignore = "requires Windows Evergreen WebView2 Runtime"]
    fn hidden_webview2_drop_closes_worker() {
        let parent_doc =
            r#"<!doctype html><html><head><meta charset="utf-8"></head><body><p>idle</p></body></html>"#
                .to_string();
        let (guard, _rx) = open_with_options(
            parent_doc,
            TEST_TOKEN.to_string(),
            true,
            OpenOptions {
                show_window: false,
                startup_timeout: Duration::from_secs(20),
            },
        )
        .expect("hidden WebView2 window should start");

        let closed = Arc::clone(&guard.closed);
        drop(guard);

        let (lock, cvar) = &*closed;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut done = lock.lock().unwrap();
        while !*done {
            let now = Instant::now();
            assert!(
                now < deadline,
                "worker thread did not exit after guard drop"
            );
            let (next, _) = cvar.wait_timeout(done, deadline - now).unwrap();
            done = next;
        }
    }

    /// Opt-in Windows native test verifying that a mismatched bridge token fails
    /// closed with `Err("operation_restricted")` and terminates the worker.
    #[test]
    #[ignore = "requires Windows Evergreen WebView2 Runtime"]
    fn hidden_webview2_rejects_bad_token_and_closes() {
        let wrong_token = "0000000000000000000000000000000000000000000000000000000000000000";
        let parent_doc = format!(
            r#"<!doctype html><html><head><meta charset="utf-8"></head><body><script>
            window.chrome.webview.postMessage(JSON.stringify({{
              token: "{wrong_token}",
              data: {{ kind: "submit", action: "forged", state: {{}} }}
            }}));
            </script></body></html>"#
        );

        let (guard, rx) = open_with_options(
            parent_doc,
            TEST_TOKEN.to_string(),
            false,
            OpenOptions {
                show_window: false,
                startup_timeout: Duration::from_secs(20),
            },
        )
        .expect("hidden WebView2 window should start");

        let outcome = recv_with_timeout(&rx, Duration::from_secs(15))
            .expect("receiver should receive terminal error within timeout");
        assert_eq!(outcome, Err(ERR_OPERATION_RESTRICTED));
        assert_channel_closed_bounded(&rx, Duration::from_secs(5));
        assert!(
            guard.wait_closed(Duration::from_secs(10)),
            "worker thread should exit after rejecting bad token"
        );
    }
}
