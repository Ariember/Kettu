//! Windows isolated bidirectional WebView2 window for interactive artifact pages.
//!
//! Runs on a dedicated COM STA thread with an exclusive InPrivate profile, offline CDP
//! enforcement, pre-document lockdown script, resource firewall, and authenticated bidirectional
//! `WebMessageReceived` / `PostWebMessageAsJson` messaging.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fmt;
use std::fs;
use std::mem::size_of;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use serde_json::Value;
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
    WM_GETMINMAXINFO, WM_QUIT, WM_SIZE, WNDCLASSEXW, WS_OVERLAPPEDWINDOW, WS_POPUP,
};
use windows::core::{BOOL, Interface, PCWSTR, PWSTR, w};

use super::protocol::{
    self, ArtifactFrameEvent, CapturedPng, ERR_AGENT_UNAVAILABLE, ERR_OPERATION_RESTRICTED,
    ERR_REQUEST_FAILED, MAX_CAPTURE_PNG_BYTES, SHELL_URL, WebResourceKind,
};
use crate::inline_surface::{self, Surface};

const WM_CLOSE_REQUESTED: u32 = WM_APP + 1;
const WM_TELL_PENDING: u32 = WM_APP + 2;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const CAPTURE_SETTLE_DELAY: Duration = Duration::from_millis(250);
const CAPTURE_TOTAL_TIMEOUT: Duration = Duration::from_secs(12);
const DEFAULT_WIDTH_PX: i32 = 1120;
const DEFAULT_HEIGHT_PX: i32 = 760;
const MIN_WIDTH_PX: i32 = 480;
const MIN_HEIGHT_PX: i32 = 340;
const MAX_OUTBOUND_QUEUE: usize = 128;
const WINDOW_CLASS_NAME: PCWSTR = w!("KettuArtifactFrameIsolatedWindow");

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
    'WebSocket',
    'WebTransport',
    'EventSource',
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
})();"#;

#[derive(Default)]
struct ShutdownTarget {
    hwnd: isize,
    thread_id: u32,
}

enum Outbound {
    Message(String),
    Zoom(u16),
}

pub(crate) struct WindowGuard {
    stop_flag: Arc<AtomicBool>,
    target: Arc<Mutex<ShutdownTarget>>,
    outbound: Arc<Mutex<VecDeque<Outbound>>>,
    bridge_token: String,
}

impl WindowGuard {
    /// Queues an authenticated JSON payload for delivery into the live WebView2 shell.
    pub(crate) fn tell(&self, data: &Value) -> bool {
        if self.stop_flag.load(Ordering::Acquire) {
            return false;
        }
        let Ok(encoded) = protocol::encode_host_tell(&self.bridge_token, data) else {
            return false;
        };
        self.enqueue(Outbound::Message(encoded))
    }

    pub(crate) fn set_zoom(&self, percent: u16) -> bool {
        self.enqueue(Outbound::Zoom(percent.clamp(25, 500)))
    }

    fn enqueue(&self, command: Outbound) -> bool {
        if let Ok(mut queue) = self.outbound.lock() {
            if queue.len() >= MAX_OUTBOUND_QUEUE {
                return false;
            }
            queue.push_back(command);
        } else {
            return false;
        }
        let (hwnd, thread_id) = match self.target.lock() {
            Ok(guard) => (guard.hwnd, guard.thread_id),
            Err(_) => (0, 0),
        };
        if hwnd != 0 {
            let h = HWND(hwnd as *mut core::ffi::c_void);
            // SAFETY: Posting custom WM_APP message to our live STA HWND.
            unsafe {
                let _ = PostMessageW(Some(h), WM_TELL_PENDING, WPARAM(0), LPARAM(0));
            }
            return true;
        }
        if thread_id != 0 {
            // SAFETY: Posting custom WM_APP message to our live STA thread queue.
            unsafe {
                let _ = PostThreadMessageW(thread_id, WM_TELL_PENDING, WPARAM(0), LPARAM(0));
            }
            return true;
        }
        false
    }

    fn request_stop(&self) {
        self.stop_flag.store(true, Ordering::Release);
        let (hwnd, thread_id) = match self.target.lock() {
            Ok(guard) => (guard.hwnd, guard.thread_id),
            Err(_) => (0, 0),
        };
        if hwnd != 0 {
            let h = HWND(hwnd as *mut core::ffi::c_void);
            // SAFETY: Posting WM_CLOSE_REQUESTED to our STA HWND.
            unsafe {
                let _ = PostMessageW(Some(h), WM_CLOSE_REQUESTED, WPARAM(0), LPARAM(0));
            }
        }
        if thread_id != 0 {
            // SAFETY: Posting WM_CLOSE_REQUESTED to our STA thread queue.
            unsafe {
                let _ = PostThreadMessageW(thread_id, WM_CLOSE_REQUESTED, WPARAM(0), LPARAM(0));
            }
        }
    }
}

impl fmt::Debug for WindowGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArtifactFrameWindowGuard")
            .field("stopped", &self.stop_flag.load(Ordering::Relaxed))
            .finish()
    }
}

impl Drop for WindowGuard {
    fn drop(&mut self) {
        self.request_stop();
        scrub_string(&mut self.bridge_token);
    }
}

type EventRx = Receiver<ArtifactFrameEvent>;
type EventTx = Sender<ArtifactFrameEvent>;

pub(in crate::artifacts_live) fn open(
    title: String,
    document: String,
    bridge_token: String,
    zh: bool,
    surface: Option<Surface>,
) -> Result<(WindowGuard, EventRx), &'static str> {
    protocol::validate_open_inputs(&document, &bridge_token)?;

    let (tx, rx) = async_channel::bounded(64);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let target = Arc::new(Mutex::new(ShutdownTarget::default()));
    let outbound = Arc::new(Mutex::new(VecDeque::new()));

    let worker_stop = Arc::clone(&stop_flag);
    let worker_target = Arc::clone(&target);
    let worker_outbound = Arc::clone(&outbound);
    let worker_token = bridge_token.clone();

    thread::Builder::new()
        .name("kettu-artifact-frame-wv2".to_string())
        .spawn(move || {
            run_worker(
                title,
                document,
                worker_token,
                zh,
                tx,
                worker_stop,
                worker_target,
                worker_outbound,
                surface,
            );
        })
        .map_err(|_| ERR_REQUEST_FAILED)?;

    Ok((
        WindowGuard {
            stop_flag,
            target,
            outbound,
            bridge_token,
        },
        rx,
    ))
}

#[derive(Clone, Copy)]
struct CaptureViewport {
    width: u32,
    height: u32,
    zh: bool,
}

/// Renders an offline HTML document to a validated PNG inside an isolated hidden InPrivate
/// WebView2 window on a dedicated COM STA thread. Serialized so concurrent captures never
/// contend on WebView2 startup resources.
pub(crate) fn capture_png(
    mut document: String,
    width: u32,
    height: u32,
    zh: bool,
) -> Result<CapturedPng, &'static str> {
    protocol::validate_capture_document(&document)?;
    let (w, h) = protocol::clamp_capture_dimensions(width, height);
    let viewport = CaptureViewport {
        width: w,
        height: h,
        zh,
    };

    static CAPTURE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let _guard = CAPTURE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| ERR_REQUEST_FAILED)?;

    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    thread::Builder::new()
        .name("kettu-wv2-capture".to_string())
        .spawn(move || {
            let result = run_capture_session(&mut document, viewport);
            scrub_string(&mut document);
            let _ = tx.send(result);
        })
        .map_err(|_| ERR_REQUEST_FAILED)?;

    rx.recv_timeout(CAPTURE_TOTAL_TIMEOUT + Duration::from_secs(2))
        .map_err(|_| ERR_REQUEST_FAILED)?
}

fn run_capture_session(
    document: &mut String,
    viewport: CaptureViewport,
) -> Result<CapturedPng, &'static str> {
    if std::env::var_os("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER").is_some() {
        return Err(ERR_OPERATION_RESTRICTED);
    }

    let _com = ComStaGuard::init()?;
    verify_webview2_runtime_available()?;

    let mut dummy_msg = MSG::default();
    // SAFETY: Force creation of this STA thread's Win32 message queue.
    unsafe {
        let _ = PeekMessageW(&mut dummy_msg, None, 0, 0, PM_NOREMOVE);
    }

    let user_data_dir = tempfile::Builder::new()
        .prefix("kettu-wv2-capture-")
        .tempdir()
        .map_err(|_| ERR_REQUEST_FAILED)?;

    let hwnd = create_hidden_capture_window(viewport.width as i32, viewport.height as i32)?;
    let (ev_tx, _ev_rx) = async_channel::bounded(4);
    let state = Rc::new(WindowState::new(
        ev_tx,
        Arc::new(Mutex::new(VecDeque::new())),
        viewport.width as i32,
        viewport.height as i32,
        None,
    ));
    let stop_flag = AtomicBool::new(false);

    let state_ptr = Rc::as_ptr(&state) as isize;
    // SAFETY: `state` outlives `GWLP_USERDATA`; cleared before window teardown.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr);
    }

    let outcome = run_capture_with_hwnd(
        hwnd,
        user_data_dir.path(),
        document,
        viewport,
        Rc::clone(&state),
        &stop_flag,
    );

    *state.webview.borrow_mut() = None;
    if let Some(controller) = state.controller.borrow_mut().take() {
        // SAFETY: Close WebView2 controller before destroying HWND.
        unsafe {
            let _ = controller.Close();
        }
    }
    // SAFETY: `hwnd` is owned by this STA thread.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
    }
    drain_messages_briefly();

    drop(_com);
    cleanup_temp_dir(user_data_dir);

    outcome
}

fn run_capture_with_hwnd(
    hwnd: HWND,
    user_data_dir: &Path,
    document: &mut String,
    viewport: CaptureViewport,
    state: Rc<WindowState>,
    stop_flag: &AtomicBool,
) -> Result<CapturedPng, &'static str> {
    let deadline = Instant::now() + CAPTURE_TOTAL_TIMEOUT;
    let env = match create_isolated_environment(
        user_data_dir,
        viewport.zh,
        deadline,
        stop_flag,
        &state,
    ) {
        Ok(env) => env,
        Err(InitError::Cancelled) => return Err(ERR_REQUEST_FAILED),
        Err(InitError::Failed(code)) => return Err(code),
    };
    let controller = match create_inprivate_controller(&env, hwnd, deadline, stop_flag, &state) {
        Ok(controller) => controller,
        Err(InitError::Cancelled) => return Err(ERR_REQUEST_FAILED),
        Err(InitError::Failed(code)) => return Err(code),
    };
    *state.controller.borrow_mut() = Some(controller.clone());

    harden_controller(&controller, hwnd)?;
    let bounds = RECT {
        left: 0,
        top: 0,
        right: viewport.width as i32,
        bottom: viewport.height as i32,
    };
    // SAFETY: Size WebView2 controller explicitly to requested capture dimensions.
    unsafe {
        let _ = controller.SetBounds(bounds);
    }
    // SAFETY: `controller` is a valid STA-bound COM pointer.
    let webview = unsafe { controller.CoreWebView2() }.map_err(|_| ERR_OPERATION_RESTRICTED)?;
    *state.webview.borrow_mut() = Some(webview.clone());
    harden_settings(&webview)?;

    let initial_nav_pending = Rc::new(Cell::new(false));
    let initial_load_done = Rc::new(Cell::new(false));
    let initial_load_ok = Rc::new(Cell::new(false));
    let dummy_token = "0".repeat(protocol::BRIDGE_TOKEN_LEN);

    install_security_guards(
        &env,
        &webview,
        hwnd,
        dummy_token,
        false,
        Rc::clone(&initial_nav_pending),
        Rc::clone(&initial_load_done),
        Rc::clone(&initial_load_ok),
        Rc::clone(&state),
    )?;

    match apply_engine_offline_and_file_picker_guards(&webview, deadline, stop_flag, &state) {
        Ok(()) => {}
        Err(InitError::Cancelled) => return Err(ERR_REQUEST_FAILED),
        Err(InitError::Failed(code)) => return Err(code),
    }
    match install_document_lockdown_script(&webview, deadline, stop_flag, &state) {
        Ok(()) => {}
        Err(InitError::Cancelled) => return Err(ERR_REQUEST_FAILED),
        Err(InitError::Failed(code)) => return Err(code),
    }

    let metrics_params = format!(
        "{{\"width\":{},\"height\":{},\"deviceScaleFactor\":1,\"mobile\":false}}",
        viewport.width, viewport.height
    );
    let metrics_wide = to_wide_null(&metrics_params);
    match call_devtools_method_json(
        &webview,
        w!("Emulation.setDeviceMetricsOverride"),
        PCWSTR(metrics_wide.as_ptr()),
        deadline,
        stop_flag,
        &state,
    ) {
        Ok(_) => {}
        Err(InitError::Cancelled) => return Err(ERR_REQUEST_FAILED),
        Err(InitError::Failed(code)) => return Err(code),
    }

    state.navigate(&webview, document, &initial_nav_pending)?;

    match pump_until(deadline, stop_flag, &state, || initial_load_done.get()) {
        PumpOutcome::Done if initial_load_ok.get() => {}
        _ => return Err(ERR_REQUEST_FAILED),
    }

    // Brief settle period so fonts, flex/grid layout, and inline canvas/SVG finish painting.
    let settle_until = (Instant::now() + CAPTURE_SETTLE_DELAY).min(deadline);
    let _ = pump_until(settle_until, stop_flag, &state, || false);

    let screenshot_json = match call_devtools_method_json(
        &webview,
        w!("Page.captureScreenshot"),
        w!("{\"format\":\"png\",\"captureBeyondViewport\":false}"),
        deadline,
        stop_flag,
        &state,
    ) {
        Ok(json_str) => json_str,
        Err(InitError::Cancelled) => return Err(ERR_REQUEST_FAILED),
        Err(InitError::Failed(code)) => return Err(code),
    };

    protocol::parse_cdp_screenshot_png(&screenshot_json, MAX_CAPTURE_PNG_BYTES)
}

struct ComStaGuard;

impl ComStaGuard {
    fn init() -> Result<Self, &'static str> {
        // SAFETY: Called once on our dedicated worker thread before COM calls.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_err() {
            return Err(ERR_REQUEST_FAILED);
        }
        Ok(Self)
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        // SAFETY: Pairs with `CoInitializeEx` on this exact STA thread.
        unsafe {
            CoUninitialize();
        }
    }
}

struct WindowState {
    tx: EventTx,
    closed_sent: Cell<bool>,
    should_exit: Cell<bool>,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    webview: RefCell<Option<ICoreWebView2>>,
    outbound: Arc<Mutex<VecDeque<Outbound>>>,
    surface: Option<Surface>,
    shell: RefCell<Option<String>>,
    ready: Cell<bool>,
    min_width: Cell<i32>,
    min_height: Cell<i32>,
}

impl WindowState {
    fn new(
        tx: EventTx,
        outbound: Arc<Mutex<VecDeque<Outbound>>>,
        min_width: i32,
        min_height: i32,
        surface: Option<Surface>,
    ) -> Self {
        Self {
            tx,
            closed_sent: Cell::new(false),
            should_exit: Cell::new(false),
            controller: RefCell::new(None),
            webview: RefCell::new(None),
            outbound,
            surface,
            shell: RefCell::new(None),
            ready: Cell::new(false),
            min_width: Cell::new(min_width),
            min_height: Cell::new(min_height),
        }
    }

    fn navigate(
        &self,
        webview: &ICoreWebView2,
        document: &mut String,
        pending: &Cell<bool>,
    ) -> Result<(), &'static str> {
        // A one-shot memory stream also supports inlined assets above NavigateToString's limit.
        self.shell.replace(Some(std::mem::take(document)));
        pending.set(true);
        let url = to_wide_null(SHELL_URL);
        unsafe { webview.Navigate(PCWSTR(url.as_ptr())) }.map_err(|_| ERR_REQUEST_FAILED)
    }

    fn emit(&self, event: ArtifactFrameEvent) {
        let _ = self.tx.try_send(event);
    }

    fn finish(&self, event: ArtifactFrameEvent) {
        if !self.closed_sent.replace(true) {
            self.emit(event);
        }
        self.should_exit.set(true);
    }

    fn flush_outbound(&self) {
        let Some(wv) = self.webview.borrow().clone() else {
            return;
        };
        let mut drained = Vec::new();
        if let Ok(mut queue) = self.outbound.lock() {
            while let Some(msg) = queue.pop_front() {
                drained.push(msg);
            }
        }
        for command in drained {
            let result = match command {
                Outbound::Message(msg) => {
                    let wide = to_wide_null(&msg);
                    unsafe { wv.PostWebMessageAsJson(PCWSTR(wide.as_ptr())) }
                }
                Outbound::Zoom(percent) => {
                    let Some(controller) = self.controller.borrow().clone() else {
                        return;
                    };
                    unsafe { controller.SetZoomFactor(f64::from(percent) / 100.) }
                }
            };
            if result.is_err() {
                self.finish(ArtifactFrameEvent::Error(ERR_REQUEST_FAILED));
                break;
            }
        }
    }

    fn resize_controller(&self, hwnd: HWND) {
        if let Some(controller) = self.controller.borrow().as_ref() {
            let mut rect = RECT::default();
            // SAFETY: `hwnd` is owned by this STA thread.
            unsafe {
                if GetClientRect(hwnd, &mut rect).is_ok() {
                    let _ = controller.SetBounds(rect);
                }
            }
        }
    }
}

struct ClosedNotifier {
    target: Arc<Mutex<ShutdownTarget>>,
}

impl Drop for ClosedNotifier {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.target.lock() {
            guard.hwnd = 0;
            guard.thread_id = 0;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_worker(
    title: String,
    mut document: String,
    mut bridge_token: String,
    zh: bool,
    tx: EventTx,
    stop_flag: Arc<AtomicBool>,
    target: Arc<Mutex<ShutdownTarget>>,
    outbound: Arc<Mutex<VecDeque<Outbound>>>,
    surface: Option<Surface>,
) {
    let _notifier = ClosedNotifier {
        target: Arc::clone(&target),
    };
    let state = Rc::new(WindowState::new(
        tx,
        outbound,
        MIN_WIDTH_PX,
        MIN_HEIGHT_PX,
        surface,
    ));

    let mut dummy_msg = MSG::default();
    // SAFETY: Force creation of this thread's Win32 message queue.
    unsafe {
        let _ = PeekMessageW(&mut dummy_msg, None, 0, 0, PM_NOREMOVE);
    }
    // SAFETY: No preconditions.
    let thread_id = unsafe { GetCurrentThreadId() };
    if let Ok(mut guard) = target.lock() {
        guard.thread_id = thread_id;
    }

    if stop_flag.load(Ordering::Acquire) {
        state.finish(ArtifactFrameEvent::Closed);
        scrub_string(&mut document);
        scrub_string(&mut bridge_token);
        return;
    }

    let result = run_webview_session(
        &title,
        &mut document,
        &mut bridge_token,
        zh,
        Rc::clone(&state),
        &stop_flag,
        &target,
    );

    scrub_string(&mut document);
    scrub_string(&mut bridge_token);

    match result {
        Ok(()) => state.finish(ArtifactFrameEvent::Closed),
        Err(code) => state.finish(ArtifactFrameEvent::Error(code)),
    }
}

fn run_webview_session(
    title: &str,
    document: &mut String,
    bridge_token: &mut String,
    zh: bool,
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
        .prefix("kettu-artifact-frame-wv2-")
        .tempdir()
        .map_err(|_| ERR_REQUEST_FAILED)?;

    let hwnd = if state.surface.is_some() {
        create_hidden_capture_window(DEFAULT_WIDTH_PX, DEFAULT_HEIGHT_PX)?
    } else {
        create_frame_window(title, zh)?
    };
    if let Ok(mut guard) = target.lock() {
        guard.hwnd = hwnd.0 as isize;
    }

    let dpi = get_window_dpi(hwnd);
    state.min_width.set(scale_px(MIN_WIDTH_PX, dpi));
    state.min_height.set(scale_px(MIN_HEIGHT_PX, dpi));

    let state_ptr = Rc::as_ptr(&state) as isize;
    // SAFETY: `state` outlives `GWLP_USERDATA`; cleared before window teardown.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr);
    }

    let outcome = run_with_hwnd(
        hwnd,
        user_data_dir.path(),
        document,
        bridge_token,
        zh,
        Rc::clone(&state),
        stop_flag,
    );

    *state.webview.borrow_mut() = None;
    if let Some(controller) = state.controller.borrow_mut().take() {
        // SAFETY: Close WebView2 controller before destroying HWND.
        unsafe {
            let _ = controller.Close();
        }
    }

    // SAFETY: `hwnd` is owned by this STA thread.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
    }
    if let Ok(mut guard) = target.lock() {
        guard.hwnd = 0;
    }
    drain_messages_briefly();

    drop(_com);
    cleanup_temp_dir(user_data_dir);

    outcome
}

fn run_with_hwnd(
    hwnd: HWND,
    user_data_dir: &Path,
    document: &mut String,
    bridge_token: &mut String,
    zh: bool,
    state: Rc<WindowState>,
    stop_flag: &AtomicBool,
) -> Result<(), &'static str> {
    if stop_flag.load(Ordering::Acquire) {
        return Ok(());
    }

    let deadline = Instant::now() + STARTUP_TIMEOUT;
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
    if state.surface.is_some() {
        inline_surface::install_focus_exit(&controller, hwnd)?;
    }
    // SAFETY: `controller` is a valid STA-bound COM pointer.
    let webview = unsafe { controller.CoreWebView2() }.map_err(|_| ERR_OPERATION_RESTRICTED)?;
    *state.webview.borrow_mut() = Some(webview.clone());
    harden_settings(&webview)?;

    let initial_nav_pending = Rc::new(Cell::new(false));
    let initial_load_done = Rc::new(Cell::new(false));
    let initial_load_ok = Rc::new(Cell::new(false));
    let token_copy = std::mem::take(bridge_token);

    install_security_guards(
        &env,
        &webview,
        hwnd,
        token_copy,
        state.surface.is_none(),
        Rc::clone(&initial_nav_pending),
        Rc::clone(&initial_load_done),
        Rc::clone(&initial_load_ok),
        Rc::clone(&state),
    )?;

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

    state.navigate(&webview, document, &initial_nav_pending)?;

    match pump_until(deadline, stop_flag, &state, || {
        initial_load_done.get() && (!initial_load_ok.get() || state.ready.get())
    }) {
        PumpOutcome::Done => {
            if !initial_load_ok.get() {
                return Err(ERR_REQUEST_FAILED);
            }
        }
        PumpOutcome::Cancelled => return Ok(()),
        PumpOutcome::TimedOut => return Err(ERR_REQUEST_FAILED),
    }

    state.flush_outbound();
    let worker = state.surface.as_ref().map(|surface| surface.attach(hwnd));
    pump_until_exit(stop_flag, &state, worker)
}

fn verify_webview2_runtime_available() -> Result<(), &'static str> {
    let mut version = PWSTR::null();
    // SAFETY: Queries system Evergreen WebView2 runtime.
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
    // SAFETY: Exclusively owned before passing into `CreateCoreWebView2EnvironmentWithOptions`.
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

    // SAFETY: Evergreen runtime with isolated temp dir.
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
    let env10: ICoreWebView2Environment10 = env
        .cast()
        .map_err(|_| InitError::Failed(ERR_OPERATION_RESTRICTED))?;
    // SAFETY: STA COM call.
    let controller_options = unsafe { env10.CreateCoreWebView2ControllerOptions() }
        .map_err(|_| InitError::Failed(ERR_OPERATION_RESTRICTED))?;
    // SAFETY: Configure InPrivate mode.
    unsafe {
        controller_options
            .SetIsInPrivateModeEnabled(true)
            .map_err(|_| InitError::Failed(ERR_OPERATION_RESTRICTED))?;
        controller_options
            .SetProfileName(w!("kettu-artifact-frame-isolated"))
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

    // SAFETY: `hwnd` is owned by this STA thread.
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
    // SAFETY: STA COM configuration before any content loads.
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
    call_devtools_method_json(
        webview,
        method_name,
        params_json,
        deadline,
        stop_flag,
        state,
    )
    .map(|_| ())
}

fn call_devtools_method_json(
    webview: &ICoreWebView2,
    method_name: PCWSTR,
    params_json: PCWSTR,
    deadline: Instant,
    stop_flag: &AtomicBool,
    state: &WindowState,
) -> Result<String, InitError> {
    let slot: Rc<RefCell<Option<Result<String, &'static str>>>> = Rc::new(RefCell::new(None));
    let slot_cb = Rc::clone(&slot);
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
        move |error_code, result_json| {
            let outcome = if error_code.is_ok() {
                Ok(result_json)
            } else {
                Err(ERR_OPERATION_RESTRICTED)
            };
            *slot_cb.borrow_mut() = Some(outcome);
            Ok(())
        },
    ));

    // SAFETY: In-process COM CDP call on STA-owned `webview`.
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
        PumpOutcome::TimedOut => Err(InitError::Failed(ERR_REQUEST_FAILED)),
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

    // SAFETY: NUL-terminated UTF-16 script installed before document load.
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
        PumpOutcome::TimedOut => Err(InitError::Failed(ERR_REQUEST_FAILED)),
    }
}

#[allow(clippy::too_many_arguments)]
fn install_security_guards(
    env: &ICoreWebView2Environment,
    webview: &ICoreWebView2,
    hwnd: HWND,
    expected_token: String,
    show_on_load: bool,
    initial_nav_pending: Rc<Cell<bool>>,
    initial_load_done: Rc<Cell<bool>>,
    initial_load_ok: Rc<Cell<bool>>,
    state: Rc<WindowState>,
) -> Result<(), &'static str> {
    let mut event_token = 0i64;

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
            let host_request = pending && uri == SHELL_URL;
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
    // SAFETY: STA COM event registration.
    unsafe { webview.add_NavigationStarting(&nav_start_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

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
            if is_success.as_bool() {
                state_for_done.resize_controller(hwnd);
                if show_on_load {
                    // SAFETY: `hwnd` is owned by this STA thread.
                    unsafe {
                        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
                        let _ = SetForegroundWindow(hwnd);
                    }
                }
            }
        }
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_NavigationCompleted(&nav_done_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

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
    // SAFETY: STA COM event registration.
    unsafe { webview.add_FrameNavigationStarting(&frame_nav_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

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
    // SAFETY: STA COM event registration.
    unsafe { webview4.add_FrameCreated(&frame_created_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let download_handler = DownloadStartingEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            // SAFETY: Cancel and hide all downloads.
            unsafe {
                let _ = args.SetCancel(true);
                let _ = args.SetHandled(true);
            }
        }
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview4.add_DownloadStarting(&download_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let new_window_handler = NewWindowRequestedEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            // SAFETY: Block popups.
            unsafe {
                let _ = args.SetHandled(true);
            }
        }
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_NewWindowRequested(&new_window_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let dialog_handler =
        ScriptDialogOpeningEventHandler::create(Box::new(move |_wv, _args| Ok(())));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_ScriptDialogOpening(&dialog_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let perm_handler = PermissionRequestedEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            // SAFETY: Deny all browser permission requests.
            unsafe {
                let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                if let Ok(args2) = args.cast::<ICoreWebView2PermissionRequestedEventArgs2>() {
                    let _ = args2.SetHandled(true);
                }
            }
        }
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_PermissionRequested(&perm_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let webview18: ICoreWebView2_18 = webview.cast().map_err(|_| ERR_OPERATION_RESTRICTED)?;
    let ext_scheme_handler =
        LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_wv, args| {
            if let Some(args) = args {
                // SAFETY: Cancel external protocol launches.
                unsafe {
                    let _ = args.SetCancel(true);
                }
            }
            Ok(())
        }));
    // SAFETY: STA COM event registration.
    unsafe { webview18.add_LaunchingExternalUriScheme(&ext_scheme_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    if let Ok(webview22) = webview.cast::<ICoreWebView2_22>() {
        // SAFETY: Intercept every resource kind from document and worker sources.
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
    let state_for_res = Rc::clone(&state);
    let web_res_handler = WebResourceRequestedEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
            let mut uri_raw = PWSTR::null();
            // SAFETY: Valid COM event args.
            unsafe {
                let _ = args.ResourceContext(&mut context);
                if let Ok(req) = args.Request() {
                    let _ = req.Uri(&mut uri_raw);
                }
            }
            let uri = take_pwstr(uri_raw);
            let kind = map_resource_context(context);
            if kind == WebResourceKind::Document
                && uri == SHELL_URL
                && let Some(mut shell) = state_for_res.shell.borrow_mut().take()
            {
                // SHCreateMemStream copies the bytes. Any second request falls through to 403.
                let stream =
                    unsafe { windows::Win32::UI::Shell::SHCreateMemStream(Some(shell.as_bytes())) };
                scrub_string(&mut shell);
                if let Some(stream) = stream
                    && let Ok(response) = unsafe {
                        env_for_res.CreateWebResourceResponse(
                            &stream,
                            200,
                            w!("OK"),
                            w!("Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer"),
                        )
                    }
                    && unsafe { args.SetResponse(&response) }.is_ok()
                {
                    return Ok(());
                }
                state_for_res.finish(ArtifactFrameEvent::Error(ERR_REQUEST_FAILED));
            }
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
    // SAFETY: STA COM event registration.
    unsafe { webview.add_WebResourceRequested(&web_res_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    if let Ok(webview5) = webview.cast::<ICoreWebView2_5>() {
        let cert_handler =
            ClientCertificateRequestedEventHandler::create(Box::new(move |_wv, args| {
                if let Some(args) = args {
                    unsafe {
                        let _ = args.SetCancel(true);
                        let _ = args.SetHandled(true);
                    }
                }
                Ok(())
            }));
        let _ = unsafe { webview5.add_ClientCertificateRequested(&cert_handler, &mut event_token) };
    }
    if let Ok(webview10) = webview.cast::<ICoreWebView2_10>() {
        let auth_handler =
            BasicAuthenticationRequestedEventHandler::create(Box::new(move |_wv, args| {
                if let Some(args) = args {
                    unsafe {
                        let _ = args.SetCancel(true);
                    }
                }
                Ok(())
            }));
        let _ =
            unsafe { webview10.add_BasicAuthenticationRequested(&auth_handler, &mut event_token) };
    }
    if let Ok(webview11) = webview.cast::<ICoreWebView2_11>() {
        let ctx_handler = ContextMenuRequestedEventHandler::create(Box::new(move |_wv, args| {
            if let Some(args) = args {
                unsafe {
                    let _ = args.SetHandled(true);
                }
            }
            Ok(())
        }));
        let _ = unsafe { webview11.add_ContextMenuRequested(&ctx_handler, &mut event_token) };
    }
    if let Ok(webview24) = webview.cast::<ICoreWebView2_24>() {
        let notif_handler = NotificationReceivedEventHandler::create(Box::new(move |_wv, args| {
            if let Some(args) = args {
                unsafe {
                    let _ = args.SetHandled(true);
                }
            }
            Ok(())
        }));
        let _ = unsafe { webview24.add_NotificationReceived(&notif_handler, &mut event_token) };
    }
    if let Ok(webview25) = webview.cast::<ICoreWebView2_25>() {
        let save_as_handler = SaveAsUIShowingEventHandler::create(Box::new(move |_wv, args| {
            if let Some(args) = args {
                unsafe {
                    let _ = args.SetCancel(true);
                }
            }
            Ok(())
        }));
        let _ = unsafe { webview25.add_SaveAsUIShowing(&save_as_handler, &mut event_token) };
    }
    if let Ok(webview27) = webview.cast::<ICoreWebView2_27>() {
        let capture_handler =
            ScreenCaptureStartingEventHandler::create(Box::new(move |_wv, args| {
                if let Some(args) = args {
                    unsafe {
                        let _ = args.SetCancel(true);
                        let _ = args.SetHandled(true);
                    }
                }
                Ok(())
            }));
        let _ = unsafe { webview27.add_ScreenCaptureStarting(&capture_handler, &mut event_token) };
    }

    let state_for_close = Rc::clone(&state);
    let close_handler = WindowCloseRequestedEventHandler::create(Box::new(move |_wv, _args| {
        state_for_close.finish(ArtifactFrameEvent::Closed);
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_WindowCloseRequested(&close_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let state_for_fail = Rc::clone(&state);
    let process_failed_handler = ProcessFailedEventHandler::create(Box::new(move |_wv, _args| {
        state_for_fail.finish(ArtifactFrameEvent::Error(ERR_REQUEST_FAILED));
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_ProcessFailed(&process_failed_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    // Persistent bidirectional WebMessageReceived: streams validated events to GPUI.
    let state_for_msg = Rc::clone(&state);
    let msg_handler = WebMessageReceivedEventHandler::create(Box::new(move |sender, args| {
        if state_for_msg.should_exit.get() {
            return Ok(());
        }
        let Some(args) = args else {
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
            return Ok(());
        }

        match protocol::parse_frame_web_message(
            &msg_source,
            &wv_source,
            &raw_message,
            &expected_token,
        ) {
            Ok(ArtifactFrameEvent::Closed) => state_for_msg.finish(ArtifactFrameEvent::Closed),
            Ok(event) => {
                if matches!(event, ArtifactFrameEvent::Live) {
                    state_for_msg.ready.set(true);
                    state_for_msg.flush_outbound();
                }
                state_for_msg.emit(event);
            }
            Err(ERR_OPERATION_RESTRICTED) => {
                state_for_msg.finish(ArtifactFrameEvent::Error(ERR_OPERATION_RESTRICTED));
            }
            Err(_) => {}
        }
        Ok(())
    }));
    // SAFETY: STA COM event registration.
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
                unsafe {
                    let _ = args.Uri(&mut uri_raw);
                    let _ = args.IsRedirected(&mut is_redirect);
                }
                let uri = take_pwstr(uri_raw);
                if !protocol::is_allowed_subframe_navigation(&uri, is_redirect.as_bool()) {
                    unsafe {
                        let _ = args.SetCancel(true);
                    }
                }
            }
            Ok(())
        }));
        let _ = unsafe { frame2.add_NavigationStarting(&nav_handler, &mut token) };
    }
    if let Ok(frame3) = frame.cast::<ICoreWebView2Frame3>() {
        let perm_handler =
            FramePermissionRequestedEventHandler::create(Box::new(move |_f, args| {
                if let Some(args) = args {
                    unsafe {
                        let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                        let _ = args.SetHandled(true);
                    }
                }
                Ok(())
            }));
        let _ = unsafe { frame3.add_PermissionRequested(&perm_handler, &mut token) };
    }
    if let Ok(frame6) = frame.cast::<ICoreWebView2Frame6>() {
        let capture_handler =
            FrameScreenCaptureStartingEventHandler::create(Box::new(move |_f, args| {
                if let Some(args) = args {
                    unsafe {
                        let _ = args.SetCancel(true);
                        let _ = args.SetHandled(true);
                    }
                }
                Ok(())
            }));
        let _ = unsafe { frame6.add_ScreenCaptureStarting(&capture_handler, &mut token) };
    }
    if let Ok(frame7) = frame.cast::<ICoreWebView2Frame7>() {
        let nested_handler =
            FrameChildFrameCreatedEventHandler::create(Box::new(move |_f, args| {
                if let Some(args) = args
                    && let Ok(child) = unsafe { args.Frame() }
                {
                    harden_frame(&child);
                }
                Ok(())
            }));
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
    } else if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA {
        WebResourceKind::Media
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
        unsafe {
            let _ = MsgWaitForMultipleObjects(None, false, wait_ms, QS_ALLINPUT);
        }
    }
}

fn pump_until_exit(
    stop_flag: &AtomicBool,
    state: &WindowState,
    mut worker: Option<inline_surface::Worker>,
) -> Result<(), &'static str> {
    loop {
        if drain_pending_messages(stop_flag, state) {
            break;
        }
        if state.should_exit.get() || stop_flag.load(Ordering::Acquire) {
            break;
        }
        if let Some(worker) = worker.as_mut() {
            worker.sync(state.controller.borrow().as_ref())?;
        }
        unsafe {
            let _ = MsgWaitForMultipleObjects(None, false, 200, QS_ALLINPUT);
        }
    }
    Ok(())
}

fn drain_pending_messages(stop_flag: &AtomicBool, state: &WindowState) -> bool {
    let mut msg = MSG::default();
    while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() } {
        if msg.message == WM_QUIT || msg.message == WM_CLOSE_REQUESTED {
            state.should_exit.set(true);
            return true;
        }
        if msg.message == WM_TELL_PENDING {
            state.flush_outbound();
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if state.should_exit.get() || stop_flag.load(Ordering::Acquire) {
            return true;
        }
    }
    false
}

fn drain_messages_briefly() {
    let deadline = Instant::now() + Duration::from_millis(80);
    let mut msg = MSG::default();
    while Instant::now() < deadline {
        if !unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() } {
            break;
        }
        if msg.message == WM_QUIT {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn ensure_window_class_registered() -> Result<HINSTANCE, &'static str> {
    static REGISTERED: OnceLock<Result<usize, &'static str>> = OnceLock::new();
    let raw = *REGISTERED.get_or_init(|| {
        let hmodule = unsafe { GetModuleHandleW(None) }.map_err(|_| ERR_REQUEST_FAILED)?;
        let hinstance = HINSTANCE(hmodule.0);
        let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: hinstance,
            hCursor: cursor,
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as *mut core::ffi::c_void),
            lpszClassName: WINDOW_CLASS_NAME,
            ..Default::default()
        };
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            return Err(ERR_REQUEST_FAILED);
        }
        Ok(hinstance.0 as usize)
    });
    raw.map(|ptr| HINSTANCE(ptr as *mut core::ffi::c_void))
}

fn create_hidden_capture_window(width: i32, height: i32) -> Result<HWND, &'static str> {
    let hinstance = ensure_window_class_registered()?;
    let title_wide = to_wide_null("Kettu Offscreen Capture");
    // Hidden borderless popup window (no WS_VISIBLE, never passed to ShowWindow) so
    // client rect matches exact capture dimensions without flashing any UI on screen.
    // SAFETY: Valid registered class, NUL-terminated UTF-16 title, no parent.
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WINDOW_CLASS_NAME,
            PCWSTR(title_wide.as_ptr()),
            WS_POPUP,
            -32_000,
            -32_000,
            width,
            height,
            None,
            None,
            Some(hinstance),
            None,
        )
    }
    .map_err(|_| ERR_REQUEST_FAILED)
}

fn create_frame_window(title: &str, zh: bool) -> Result<HWND, &'static str> {
    let hinstance = ensure_window_class_registered()?;
    let fallback_title = if zh {
        "Kettu 产物交互视图"
    } else {
        "Kettu Artifact View"
    };
    let effective = if title.trim().is_empty() {
        fallback_title
    } else {
        title
    };
    let title_wide = to_wide_null(effective);
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WINDOW_CLASS_NAME,
            PCWSTR(title_wide.as_ptr()),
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
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowState;
    match msg {
        WM_SIZE => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                state.resize_controller(hwnd);
            }
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                if let Some(mmi) = unsafe { (lparam.0 as *mut MINMAXINFO).as_mut() } {
                    mmi.ptMinTrackSize.x = state.min_width.get();
                    mmi.ptMinTrackSize.y = state.min_height.get();
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_TELL_PENDING => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                state.flush_outbound();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                state.finish(ArtifactFrameEvent::Closed);
                return LRESULT(0);
            }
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
                state.finish(ArtifactFrameEvent::Closed);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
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
    use serde_json::json;
    use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;

    fn receive(rx: &EventRx) -> ArtifactFrameEvent {
        let deadline = Instant::now() + STARTUP_TIMEOUT + Duration::from_secs(2);
        loop {
            match rx.try_recv() {
                Ok(event) => return event,
                Err(async_channel::TryRecvError::Closed) => panic!("artifact channel closed"),
                Err(async_channel::TryRecvError::Empty) => {
                    assert!(Instant::now() < deadline, "timed out waiting for WebView2");
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    #[test]
    #[ignore = "requires Windows WebView2"]
    fn hidden_webview2_inline_artifact_large_page_and_modes() {
        let token = "1".repeat(protocol::BRIDGE_TOKEN_LEN);
        let doc = format!(
            r#"<!doctype html><html><body><!--{}-->
            <iframe sandbox="allow-scripts" srcdoc="<script>parent.postMessage('ready','*')</script>"></iframe>
            <script>
            const send=data=>chrome.webview.postMessage(JSON.stringify({{token:'{token}',data}}));
            addEventListener('message',e=>{{ if(e.data==='ready')send({{t:'live'}}); }});
            chrome.webview.addEventListener('message',e=>{{
              if(e.data.token!=='{token}')return;
              const mode=e.data.data.mode;
              if(mode==='select')send({{t:'draft',dirty:true}});
              if(mode==='comment')send({{t:'comment',body:'Hello',anchor:{{offset:4}}}});
              if(mode===null)send({{t:'closed'}});
            }});
            </script></body></html>"#,
            "x".repeat(3 * 1024 * 1024),
        );
        let (window, events) = open(
            "Inline test".into(),
            doc,
            token,
            false,
            Some(Surface::default()),
        )
        .unwrap();
        assert_eq!(receive(&events), ArtifactFrameEvent::Live);
        assert!(window.set_zoom(125));
        assert!(window.tell(&json!({"t":"mode", "mode":"select"})));
        assert_eq!(receive(&events), ArtifactFrameEvent::Draft(true));
        let hwnd = HWND(window.target.lock().unwrap().hwnd as _);
        assert!(!hwnd.0.is_null());
        assert!(!unsafe { IsWindowVisible(hwnd) }.as_bool());
        assert!(window.tell(&json!({"t":"mode", "mode":"comment"})));
        assert_eq!(
            receive(&events),
            ArtifactFrameEvent::Comment {
                body: "Hello".into(),
                anchor: json!({"offset": 4}),
            }
        );
        assert!(window.tell(&json!({"t":"mode", "mode":null})));
        assert_eq!(receive(&events), ArtifactFrameEvent::Closed);
    }

    #[test]
    #[ignore = "requires Windows WebView2 and repository Node dependencies"]
    fn hidden_webview2_artifact_interaction() {
        // Use the actual TypeScript shell, CSP, sandbox and message ports. Neither the
        // test page nor its driver sends any synthetic events to the native bridge.
        let fixture = std::process::Command::new("node")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "preview/live-artifact-frame.test.mjs",
                "--inline-browser-fixture",
            ])
            .output()
            .expect("run the artifact shell builder");
        assert!(fixture.status.success(), "artifact shell builder failed");
        let mut data: Value = serde_json::from_slice(&fixture.stdout).expect("read the test shell");
        let offset = data["offset"].as_u64().unwrap();
        let (window, events) = open(
            "Artifact test".into(),
            data["document"].take().as_str().unwrap().to_owned(),
            data["bridgeToken"].take().as_str().unwrap().to_owned(),
            false,
            Some(Surface::default()),
        )
        .unwrap();
        assert_eq!(receive(&events), ArtifactFrameEvent::Live);
        for mode in ["comment", "select"] {
            if mode == "select" {
                assert!(window.tell(&json!({"t":"mode", "mode":null})));
            }
            assert!(window.tell(&json!({"t":"mode","mode":mode})));
            assert_eq!(
                receive(&events),
                ArtifactFrameEvent::Select {
                    selection: json!({"tag":"h1", "text":"Old heading", "src":offset}),
                }
            );
        }
        assert_eq!(receive(&events), ArtifactFrameEvent::Draft(true));
        let edit = ArtifactFrameEvent::EditElement {
            path: "index.html".into(),
            offset,
            style: Value::Null,
            text: Some("New heading".into()),
        };
        assert_eq!(receive(&events), edit);
        assert!(window.tell(&json!({"t":"result","error":"Conflict"})));
        assert_eq!(receive(&events), edit);
        assert!(window.tell(&json!({"t":"result","error":null})));
        assert_eq!(receive(&events), ArtifactFrameEvent::Draft(false));
    }

    #[test]
    #[ignore = "requires Windows WebView2"]
    fn hidden_webview2_artifact_thumbnail_accepts_large_page() {
        let html = format!(
            "<!doctype html><body style='background:#126b64'><!--{}--></body>",
            "x".repeat(3 * 1024 * 1024),
        );
        let capture = capture_png(html, 640, 400, false).unwrap();
        assert_eq!((capture.width, capture.height), (640, 400));
    }
}
